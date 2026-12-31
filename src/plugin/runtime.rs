//! Red plugin instances, host requests, snapshots, timers and staged effects.
//! Each Lua or Husk instance owns its handlers and borrows the shared Red host.

#[path = "lua/mod.rs"]
pub(crate) mod lua;

pub use crate::plugin_contract::dialogs::{ComposerHandle, PickerHandle};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use husk::{
    heap_cell_size, heap_value_size, AnnotatedFunction, Calls, CompileOptions, CompiledModule,
    Engine, FunctionRef, FunctionRetainer, HostValue as Value, Instance as HuskInstance, Limits,
    NativeModule, PackageLimits, ResolvedPackage, SemanticProfile,
};
use husk_ast::{
    EnumVariantFields, File as HuskFile, ItemKind, StructField, TypeExpr, TypeExprKind,
};
#[path = "husk_host.rs"]
mod hosting;
use hosting::{activate, invoke_hook, plugin_engine};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    action::Action,
    assets::RuntimeAssetKind,
    config::PluginPermissions,
    dispatcher::Dispatcher,
    log,
    plugin::{
        host::{PluginRequest, PluginResponse, ACTION_DISPATCHER},
        process::{ProcessManager, ProcessSpawnOptions},
    },
    plugin_contract::dialogs::{
        ComposerCallback, ComposerCallbackKind, PickerCallback, PickerCallbackKind,
    },
    theme::Theme,
    ui::{PickerItem, PickerOptions},
};

use super::{
    Decoration, GutterSign, OverlayConfig, PanelConfig, PanelRow, TextPanelBlock, TextPanelStatus,
    TreePanelModel, TreePanelSpec, WindowBarConfig, WindowBarSegment,
};
use super::{WorkspaceConfig, WorkspaceModel};

#[derive(Debug)]
struct PendingTimeout {
    id: String,
    expires_at: Instant,
}

const PLUGIN_INSTRUCTION_BUDGET: usize = 100_000;
static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();

#[cfg(all(test, unix))]
#[path = "git_refresh_tests.rs"]
mod git_refresh_tests;

/// User-facing metadata attached to a registered Red plugin command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandMetadata {
    pub title: Option<String>,
    pub category: Option<String>,
    pub description: Option<String>,
    pub aliases: Vec<String>,
    pub visible: bool,
    pub scope: CommandScope,
    /// Opt in to receiving one `CommandInvocation` callback argument.
    pub arguments: bool,
    /// Optional literal completion choices, indexed by argument position.
    pub completions: Vec<Vec<String>>,
}

impl Default for CommandMetadata {
    fn default() -> Self {
        Self {
            title: None,
            category: None,
            description: None,
            aliases: Vec::new(),
            visible: true,
            scope: CommandScope::Editor,
            arguments: false,
            completions: Vec::new(),
        }
    }
}

pub(crate) fn validate_command_arguments(
    arguments: bool,
    completions: &[Vec<String>],
) -> anyhow::Result<()> {
    anyhow::ensure!(
        arguments || completions.is_empty(),
        "command completions require arguments = true"
    );
    anyhow::ensure!(
        completions
            .iter()
            .flatten()
            .all(|value| !value.is_empty() && !value.chars().any(char::is_whitespace)),
        "command completion choices must be nonempty single arguments"
    );
    Ok(())
}

/// Surfaces from which a registered plugin command may be invoked by keymap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandScope {
    /// Only dispatch the command through the keymap owned by the active editor surface.
    #[default]
    Editor,
    /// Allow configured normal-mode bindings to invoke the command from focused panels too.
    Global,
}

/// Opaque identifier for a one-shot request issued by a Red plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(i64);

impl RequestId {
    #[must_use]
    pub const fn from_raw(value: i64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

struct RedHost {
    generation: Option<std::sync::Weak<()>>,
    fixture: Option<lua::Services>,
    request_ids: Sequence,
    picker_ids: Sequence,
    composer_ids: Sequence,
    dispatcher: Arc<Dispatcher<PluginRequest, PluginResponse>>,
    process_manager: ProcessManager,
    /// Plugins that have called their companion, which runs in the editor.
    companion_owners: HashSet<String>,
    pending_timeouts: Vec<PendingTimeout>,
    next_timeout_at: Option<Instant>,
    snapshots: HashMap<String, Value>,
    editor_theme: Option<(Box<Theme>, Value)>,
    viewport_rows: Vec<(super::host::ViewportRow, Value)>,
    policy: RedPluginPolicy,
    staged_policy: Option<RedPluginPolicy>,
    teardown_policy: Option<RedPluginPolicy>,
    policy_phase: PolicyPhase,
    staged_effects: Option<Vec<StagedHostEffect>>,
    staged_replacement_start: Option<usize>,
    staged_teardown_start: Option<usize>,
    git_core: Option<lua::Plugin>,
    neotree_core: Option<lua::Plugin>,
}

/// Retained handlers belong to their originating engine and generation.
#[derive(Debug, Clone)]
enum Handler {
    Husk(FunctionRef),
    Lua(lua::Handler),
}

impl Handler {
    fn plugin(&self) -> &str {
        match self {
            Self::Husk(callback) => callback.plugin(),
            Self::Lua(callback) => callback.owner(),
        }
    }
}

impl From<FunctionRef> for Handler {
    fn from(callback: FunctionRef) -> Self {
        Self::Husk(callback)
    }
}

enum DialogHandlers<'a, 'vm> {
    Husk(&'a mut FunctionRetainer<'vm>),
    Picker(Box<PickerHandlers>),
    Composer(Box<ComposerHandlers>),
}

impl DialogHandlers<'_, '_> {
    fn picker(
        input: Option<Self>,
        value: Option<&Value>,
        action: &str,
    ) -> anyhow::Result<PickerHandlers> {
        match (input, value) {
            (Some(Self::Picker(handlers)), _) => Ok(*handlers),
            (Some(Self::Husk(functions)), Some(value)) => {
                red_picker_handlers(functions, value, action)
            }
            _ => anyhow::bail!("{action} requires PickerHandlers"),
        }
    }
    fn composer(
        input: Option<Self>,
        value: Option<&Value>,
        action: &str,
    ) -> anyhow::Result<ComposerHandlers> {
        match (input, value) {
            (Some(Self::Composer(handlers)), _) => Ok(*handlers),
            (Some(Self::Husk(functions)), Some(value)) => {
                red_composer_handlers(functions, value, action)
            }
            _ => anyhow::bail!("{action} requires ComposerHandlers"),
        }
    }
}

#[derive(Debug, Clone)]
struct RedCommand {
    callback: Handler,
    metadata: CommandMetadata,
}

#[derive(Debug, Clone)]
enum PayloadTypeDefinition {
    Record(Vec<(String, TypeExpr)>),
    Enum(Vec<PayloadVariant>),
}

#[derive(Debug, Clone)]
struct PayloadVariant {
    name: String,
    fields: PayloadVariantFields,
}

#[derive(Debug, Clone)]
enum PayloadVariantFields {
    Unit,
    Tuple(Vec<TypeExpr>),
    Record(Vec<(String, TypeExpr)>),
}

#[derive(Debug, Clone, Default)]
struct PluginPayloadSchema {
    profile: SemanticProfile,
    definitions: HashMap<String, PayloadTypeDefinition>,
}

pub(super) enum PreparedStartupPlugin {
    Lua(Box<lua::Plugin>),
    Husk(Box<PreparedPlugin>),
}

pub(super) struct PreparedPlugin {
    engine: Engine<RedHost>,
    program: CompiledModule,
    payload_schema: PluginPayloadSchema,
}

impl PluginPayloadSchema {
    fn for_source(source: &HuskFile, profile: SemanticProfile) -> Self {
        let mut schema = Self {
            profile,
            ..Default::default()
        };
        schema.add_module(source, &[]);
        schema
    }

    fn definition(&self, name: &str) -> Option<&PayloadTypeDefinition> {
        self.definitions
            .get(name)
            .or_else(|| red_host_payload_schema(self.profile).definitions.get(name))
    }

    fn add_module(&mut self, syntax: &HuskFile, module_path: &[String]) {
        let qualify = |name: &str| {
            if module_path.is_empty() {
                name.to_string()
            } else {
                format!("{}::{name}", module_path.join("::"))
            }
        };
        for item in &syntax.items {
            match &item.kind {
                ItemKind::Struct { name, fields, .. } => {
                    self.definitions.insert(
                        qualify(&name.name),
                        PayloadTypeDefinition::Record(payload_record_fields(fields)),
                    );
                }
                ItemKind::Enum { name, variants, .. } => {
                    let variants = variants
                        .iter()
                        .map(|variant| PayloadVariant {
                            name: variant.name.name.clone(),
                            fields: match &variant.fields {
                                EnumVariantFields::Unit => PayloadVariantFields::Unit,
                                EnumVariantFields::Tuple(fields) => {
                                    PayloadVariantFields::Tuple(fields.clone())
                                }
                                EnumVariantFields::Struct(fields) => {
                                    PayloadVariantFields::Record(payload_record_fields(fields))
                                }
                            },
                        })
                        .collect();
                    self.definitions
                        .insert(qualify(&name.name), PayloadTypeDefinition::Enum(variants));
                }
                _ => {}
            }
        }
    }

    fn callback_argument(
        &self,
        callback: &FunctionRef,
        index: usize,
        payload: &serde_json::Value,
    ) -> anyhow::Result<Value> {
        let parameter = callback.parameters().get(index).and_then(Option::as_ref);
        let Some(parameter) = parameter else {
            return Ok(Value::from_json(payload.clone()));
        };
        self.decode(
            parameter,
            callback.module(),
            payload,
            callback.function(),
            0,
        )
    }

    fn named_record(&self, name: &str, payload: &serde_json::Value) -> anyhow::Result<Value> {
        let Some(PayloadTypeDefinition::Record(fields)) = self.definition(name) else {
            return Ok(Value::from_json(payload.clone()));
        };
        self.decode_record(name, fields, "", payload, name, 0)
    }

    fn decode(
        &self,
        expected: &TypeExpr,
        module: &str,
        payload: &serde_json::Value,
        path: &str,
        depth: usize,
    ) -> anyhow::Result<Value> {
        anyhow::ensure!(
            depth < 64,
            "host payload nesting exceeds the limit at `{path}`"
        );
        match &expected.kind {
            TypeExprKind::Generic { name, args } if name.name == "Option" && args.len() == 1 => {
                if payload.is_null() {
                    Ok(Value::option(None))
                } else {
                    Ok(Value::option(Some(self.decode(
                        &args[0],
                        module,
                        payload,
                        path,
                        depth + 1,
                    )?)))
                }
            }
            TypeExprKind::Array(element) => {
                let Some(values) = payload.as_array() else {
                    return Ok(Value::from_json(payload.clone()));
                };
                Ok(Value::Array(Arc::new(
                    values
                        .iter()
                        .enumerate()
                        .map(|(index, value)| {
                            self.decode(
                                element,
                                module,
                                value,
                                &format!("{path}[{index}]"),
                                depth + 1,
                            )
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?,
                )))
            }
            TypeExprKind::Tuple(elements) => {
                let Some(values) = payload.as_array() else {
                    return Ok(Value::from_json(payload.clone()));
                };
                if values.len() != elements.len() {
                    return Ok(Value::from_json(payload.clone()));
                }
                Ok(Value::Tuple(Arc::new(
                    elements
                        .iter()
                        .zip(values)
                        .enumerate()
                        .map(|(index, (element, value))| {
                            self.decode(
                                element,
                                module,
                                value,
                                &format!("{path}[{index}]"),
                                depth + 1,
                            )
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?,
                )))
            }
            TypeExprKind::Named(name) => {
                let qualified = if module.is_empty() {
                    name.name.clone()
                } else {
                    format!("{module}::{}", name.name)
                };
                let (type_name, definition) = self
                    .definition(&qualified)
                    .map(|definition| (qualified.as_str(), definition))
                    .or_else(|| {
                        self.definition(&name.name)
                            .map(|definition| (name.name.as_str(), definition))
                    })
                    .map_or((name.name.as_str(), None), |(name, definition)| {
                        (name, Some(definition))
                    });
                match definition {
                    Some(PayloadTypeDefinition::Record(fields)) => {
                        self.decode_record(type_name, fields, module, payload, path, depth + 1)
                    }
                    Some(PayloadTypeDefinition::Enum(variants)) => {
                        self.decode_enum(type_name, variants, module, payload, path, depth + 1)
                    }
                    None => Ok(Value::from_json(payload.clone())),
                }
            }
            _ => Ok(Value::from_json(payload.clone())),
        }
    }

    fn decode_record(
        &self,
        type_name: &str,
        declared: &[(String, TypeExpr)],
        module: &str,
        payload: &serde_json::Value,
        path: &str,
        depth: usize,
    ) -> anyhow::Result<Value> {
        let Some(object) = payload.as_object() else {
            return Ok(Value::from_json(payload.clone()));
        };
        let mut fields = object
            .iter()
            .map(|(name, value)| (name.clone(), Value::from_json(value.clone())))
            .collect::<BTreeMap<_, _>>();
        for (name, expected) in declared {
            let field_path = format!("{path}.{name}");
            if let Some(value) = object.get(name) {
                fields.insert(
                    name.clone(),
                    self.decode(expected, module, value, &field_path, depth + 1)?,
                );
            } else if is_option_type(expected) {
                fields.insert(name.clone(), Value::option(None));
            }
        }
        Ok(Value::Struct {
            type_name: type_name.to_string(),
            fields: Arc::new(fields),
        })
    }

    fn decode_enum(
        &self,
        type_name: &str,
        variants: &[PayloadVariant],
        module: &str,
        payload: &serde_json::Value,
        path: &str,
        depth: usize,
    ) -> anyhow::Result<Value> {
        let tag = payload.as_str().or_else(|| {
            payload.as_object().and_then(|object| {
                ["$case", "type", "session_update", "kind"]
                    .iter()
                    .find_map(|name| object.get(*name).and_then(serde_json::Value::as_str))
            })
        });
        let variant = tag.and_then(|tag| {
            variants
                .iter()
                .find(|variant| variant.name == tag || payload_variant_name(&variant.name) == tag)
        });
        let Some(variant) =
            variant.or_else(|| variants.iter().find(|variant| variant.name == "Unknown"))
        else {
            anyhow::bail!(
                "unknown host event variant `{}` for `{type_name}` at `{path}`",
                tag.unwrap_or("<missing>")
            );
        };
        let fields = match &variant.fields {
            PayloadVariantFields::Unit => Vec::new(),
            PayloadVariantFields::Tuple(types) => {
                if let Some(values) = payload.get("$fields").and_then(serde_json::Value::as_array) {
                    anyhow::ensure!(
                        values.len() == types.len(),
                        "host variant `{type_name}::{}` has the wrong tuple arity at `{path}`",
                        variant.name
                    );
                    types
                        .iter()
                        .zip(values)
                        .enumerate()
                        .map(|(index, (expected, value))| {
                            self.decode(
                                expected,
                                module,
                                value,
                                &format!("{path}[{index}]"),
                                depth + 1,
                            )
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?
                } else if types.len() == 1 {
                    vec![self.decode(&types[0], module, payload, path, depth + 1)?]
                } else {
                    anyhow::bail!(
                        "host variant `{type_name}::{}` has no tuple payload at `{path}`",
                        variant.name
                    );
                }
            }
            PayloadVariantFields::Record(fields) => vec![self.decode_record(
                &format!("{type_name}::{}", variant.name),
                fields,
                module,
                payload,
                path,
                depth + 1,
            )?],
        };
        Ok(Value::Variant {
            type_name: type_name.to_string(),
            case: variant.name.clone(),
            fields: Arc::new(fields),
        })
    }
}

fn payload_record_fields(fields: &[StructField]) -> Vec<(String, TypeExpr)> {
    fields
        .iter()
        .map(|field| (field.name.name.clone(), field.ty.clone()))
        .collect()
}

fn is_option_type(ty: &TypeExpr) -> bool {
    matches!(
        &ty.kind,
        TypeExprKind::Generic { name, args } if name.name == "Option" && args.len() == 1
    )
}

fn payload_variant_name(name: &str) -> String {
    let mut result = String::new();
    for (index, character) in name.chars().enumerate() {
        if character.is_ascii_uppercase() {
            if index > 0 {
                result.push('_');
            }
            result.extend(character.to_lowercase());
        } else {
            result.push(character);
        }
    }
    result
}

#[derive(Debug, Clone, Default)]
struct RedPluginPolicy {
    lua_owners: lua::Owners,
    commands: HashMap<String, RedCommand>,
    event_listeners: HashMap<String, Arc<Vec<Handler>>>,
    pending_requests: HashMap<RequestId, PendingRequest>,
    picker_handlers: HashMap<PickerHandle, PickerRegistration>,
    composer_handlers: HashMap<ComposerHandle, ComposerRegistration>,
    plugin_states: HashMap<String, HashMap<String, husk::RetainedValue>>,
    typed_states: HashMap<String, husk::RetainedValue>,
    state_initializers: HashMap<String, FunctionRef>,
    state_record_types: HashMap<String, String>,
    payload_schemas: HashMap<String, Arc<PluginPayloadSchema>>,
    lifecycle_callbacks: HashMap<String, HashMap<String, FunctionRef>>,
    config_bindings: HashMap<String, HashSet<Option<String>>>,
}
/// Correlation IDs span active and staged generations. Rollback can skip
/// unused values, while teardown and activation always get distinct IDs.
#[derive(Default)]
struct Sequence(i64);

impl Sequence {
    fn advance(&mut self, max: i64) -> i64 {
        self.0 = if self.0 == max { 1 } else { self.0 + 1 };
        self.0
    }
}

#[derive(Debug, Clone, Default)]
struct PickerHandlers {
    selected: Option<Handler>,
    cancelled: Option<Handler>,
    changed: Option<Handler>,
    query: Option<Handler>,
    action: Option<Handler>,
}

impl PickerHandlers {
    fn callback(&self, kind: PickerCallbackKind) -> Option<&Handler> {
        match kind {
            PickerCallbackKind::Selected => self.selected.as_ref(),
            PickerCallbackKind::Cancelled => self.cancelled.as_ref(),
            PickerCallbackKind::Changed => self.changed.as_ref(),
            PickerCallbackKind::Query => self.query.as_ref(),
            PickerCallbackKind::Action => self.action.as_ref(),
        }
    }

    fn is_empty(&self) -> bool {
        self.selected.is_none()
            && self.cancelled.is_none()
            && self.changed.is_none()
            && self.query.is_none()
            && self.action.is_none()
    }
}

/// A plugin request awaiting its result, and the host request that produced it.
#[derive(Debug, Clone)]
struct PendingRequest {
    callback: Handler,
    request: String,
}

#[derive(Debug, Clone)]
struct PickerRegistration {
    plugin: String,
    handlers: PickerHandlers,
}

#[derive(Debug, Clone, Default)]
struct ComposerHandlers {
    submitted: Option<Handler>,
    cancelled: Option<Handler>,
}

impl ComposerHandlers {
    fn callback(&self, kind: ComposerCallbackKind) -> Option<&Handler> {
        match kind {
            ComposerCallbackKind::Submitted => self.submitted.as_ref(),
            ComposerCallbackKind::Cancelled => self.cancelled.as_ref(),
        }
    }

    fn is_empty(&self) -> bool {
        self.submitted.is_none() && self.cancelled.is_none()
    }
}

#[derive(Debug, Clone)]
struct ComposerRegistration {
    plugin: String,
    handlers: ComposerHandlers,
}

impl RedPluginPolicy {
    fn remove_plugin(&mut self, plugin: &str) {
        self.lua_owners.release(plugin);
        self.commands
            .retain(|_, command| command.callback.plugin() != plugin);
        self.event_listeners.retain(|_, callbacks| {
            Arc::make_mut(callbacks).retain(|callback| callback.plugin() != plugin);
            !callbacks.is_empty()
        });
        self.pending_requests
            .retain(|_, pending| pending.callback.plugin() != plugin);
        self.picker_handlers
            .retain(|_, registration| registration.plugin != plugin);
        self.composer_handlers
            .retain(|_, registration| registration.plugin != plugin);
        self.plugin_states.remove(plugin);
        self.typed_states.remove(plugin);
        self.state_initializers.remove(plugin);
        self.state_record_types.remove(plugin);
        self.payload_schemas.remove(plugin);
        self.lifecycle_callbacks.remove(plugin);
        self.config_bindings.remove(plugin);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PolicyPhase {
    #[default]
    Active,
    Replacement,
    Teardown,
}

enum StagedHostEffect {
    Request(Box<PluginRequest>, Option<std::sync::Weak<()>>),
    Log(String),
    ScheduleTimeout { id: String, delay_ms: u64 },
    CancelTimeout(String),
}

impl RedHost {
    #[cfg(test)]
    fn new(process_permissions: HashMap<String, PluginPermissions>) -> Self {
        Self::with_dispatcher(process_permissions, Arc::new(Dispatcher::new()))
    }

    fn with_dispatcher(
        process_permissions: HashMap<String, PluginPermissions>,
        dispatcher: Arc<Dispatcher<PluginRequest, PluginResponse>>,
    ) -> Self {
        Self {
            dispatcher,
            generation: None,
            fixture: None,
            process_manager: ProcessManager::new(process_permissions),
            companion_owners: HashSet::new(),
            pending_timeouts: Vec::new(),
            next_timeout_at: None,
            snapshots: HashMap::new(),
            editor_theme: None,
            viewport_rows: Vec::new(),
            request_ids: Sequence::default(),
            picker_ids: Sequence::default(),
            composer_ids: Sequence::default(),
            policy: RedPluginPolicy::default(),
            staged_policy: None,
            teardown_policy: None,
            policy_phase: PolicyPhase::Active,
            staged_effects: None,
            staged_replacement_start: None,
            staged_teardown_start: None,
            git_core: None,
            neotree_core: None,
        }
    }

    fn set_snapshot(&mut self, name: impl Into<String>, value: serde_json::Value) {
        self.snapshots.insert(name.into(), Value::from_json(value));
    }

    fn update_viewport_cursor(&mut self, cursor: serde_json::Value) -> bool {
        let Some(Value::Object(viewport)) = self.snapshots.get_mut("viewport_layout") else {
            return false;
        };
        if !viewport.contains_key("cursor") {
            return false;
        }
        Arc::make_mut(viewport).insert("cursor".to_string(), Value::from_json(cursor));
        true
    }

    /// Patch coordinates without cloning viewport rows or serializing the theme.
    fn patch_focus(
        &mut self,
        window: &crate::window::Window,
        cursor: &super::host::PluginCursor,
        byte_column: usize,
    ) -> bool {
        let active_record = |value: &Value| matches!(value, Value::Object(m) if matches!(m.get("active"),Some(Value::Bool(true))));
        let Some(Value::Object(payload)) = self.snapshots.get_mut("windows") else {
            return false;
        };
        let Some(Value::Array(windows)) = Arc::make_mut(payload).get_mut("windows") else {
            return false;
        };
        let Some(Value::Object(record)) =
            Arc::make_mut(windows).iter_mut().find(|v| active_record(v))
        else {
            return false;
        };
        if record.get("window_id") != Some(&Value::Int(window.id.0 as i64))
            || record.get("buffer_index") != Some(&Value::Int(window.buffer_index as i64))
        {
            return false;
        }
        let record = Arc::make_mut(record);
        record.insert("cursor".into(), Value::from_json(serde_json::json!(cursor)));
        record.insert(
            "lsp_position".into(),
            Value::from_json(cursor.lsp_position()),
        );
        record.insert("vtop".into(), Value::Int(window.vtop as i64));
        record.insert("vleft".into(), Value::Int(window.vleft as i64));
        record.insert(
            "viewport".into(),
            Value::from_json(serde_json::json!({"top":window.vtop,"left":window.vleft})),
        );

        let Some(Value::Object(info)) = self.snapshots.get_mut("editor_info") else {
            return false;
        };
        let info = Arc::make_mut(info);
        for (field, number) in [
            ("cx", window.cx),
            ("cy", window.cy),
            ("vtop", window.vtop),
            ("vleft", window.vleft),
            ("skipcol", window.skipcol),
            ("vx", window.vx),
        ] {
            info.insert(field.into(), Value::Int(number as i64));
        }
        info.insert("wrap".into(), Value::Bool(window.wrap));
        let Some(Value::Array(buffers)) = info.get_mut("buffers") else {
            return false;
        };
        let Some(Value::Object(buffer)) =
            Arc::make_mut(buffers).iter_mut().find(|v| active_record(v))
        else {
            return false;
        };
        let buffer = Arc::make_mut(buffer);
        buffer.insert("line".into(), Value::Int(cursor.y as i64));
        buffer.insert("column".into(), Value::Int(byte_column as i64));
        true
    }

    fn poll_process_events(&mut self) -> Vec<serde_json::Value> {
        self.process_manager
            .poll_events()
            .into_iter()
            .filter_map(|event| serde_json::to_value(event).ok())
            .collect()
    }

    fn begin_initial_activation(&mut self) {
        self.staged_policy = Some(self.policy.clone());
        self.teardown_policy = None;
        self.policy_phase = PolicyPhase::Teardown;
        self.staged_effects = Some(Vec::new());
        self.staged_replacement_start = None;
        self.staged_teardown_start = None;
    }

    fn begin_reload(&mut self) {
        self.begin_initial_activation();
        // State export runs against a cloned previous-policy snapshot, just as
        // the compatibility VM evaluates it on a cloned previous VM. This
        // keeps export-time state mutations transactional when export fails.
        self.teardown_policy = Some(self.policy.clone());
    }

    fn commit_reload(&mut self) {
        if let Some(policy) = self.staged_policy.take() {
            self.policy = policy;
        }
        self.teardown_policy = None;
        self.policy_phase = PolicyPhase::Active;
        let mut effects = self.staged_effects.take().unwrap_or_default();
        if let (Some(replacement), Some(teardown)) = (
            self.staged_replacement_start.take(),
            self.staged_teardown_start.take(),
        ) {
            if replacement <= teardown && teardown <= effects.len() {
                effects[replacement..].rotate_left(teardown - replacement);
            }
        }
        for effect in effects {
            match effect {
                StagedHostEffect::Request(request, generation) => {
                    self.dispatcher.send_scoped(*request, generation)
                }
                StagedHostEffect::Log(message) => log!("[PLUGIN] {}", message),
                StagedHostEffect::ScheduleTimeout { id, delay_ms } => {
                    self.schedule_timeout_with_id(id, delay_ms);
                }
                StagedHostEffect::CancelTimeout(id) => self.cancel_timeout(&id),
            }
        }
    }

    fn rollback_reload(&mut self) {
        self.staged_policy = None;
        self.teardown_policy = None;
        self.policy_phase = PolicyPhase::Active;
        self.staged_effects = None;
        self.staged_replacement_start = None;
        self.staged_teardown_start = None;
    }

    fn policies(&self) -> impl Iterator<Item = &RedPluginPolicy> {
        std::iter::once(&self.policy)
            .chain(self.staged_policy.iter())
            .chain(self.teardown_policy.iter())
    }

    fn allocate_request_id(&mut self) -> RequestId {
        loop {
            let id = RequestId::from_raw(self.request_ids.advance(i64::MAX));
            if self
                .policies()
                .all(|p| !p.pending_requests.contains_key(&id))
            {
                return id;
            }
        }
    }

    fn allocate_picker_handle(&mut self) -> PickerHandle {
        loop {
            let id = PickerHandle::from_raw(self.picker_ids.advance(i64::from(i32::MAX)) as i32);
            if self
                .policies()
                .all(|p| !p.picker_handlers.contains_key(&id))
            {
                return id;
            }
        }
    }

    fn allocate_composer_handle(&mut self) -> ComposerHandle {
        loop {
            let id =
                ComposerHandle::from_raw(self.composer_ids.advance(i64::from(i32::MAX)) as i32);
            if self
                .policies()
                .all(|p| !p.composer_handlers.contains_key(&id))
            {
                return id;
            }
        }
    }

    fn policy(&self) -> &RedPluginPolicy {
        match self.policy_phase {
            PolicyPhase::Active => &self.policy,
            PolicyPhase::Replacement => self.staged_policy.as_ref().unwrap_or(&self.policy),
            PolicyPhase::Teardown => self.teardown_policy.as_ref().unwrap_or(&self.policy),
        }
    }

    fn policy_mut(&mut self) -> &mut RedPluginPolicy {
        match self.policy_phase {
            PolicyPhase::Active => &mut self.policy,
            PolicyPhase::Replacement => self.staged_policy.as_mut().unwrap_or(&mut self.policy),
            PolicyPhase::Teardown => self.teardown_policy.as_mut().unwrap_or(&mut self.policy),
        }
    }

    /// Stops the processes of a plugin that was unloaded or replaced.
    fn stop_processes(&mut self, plugin: &str) {
        self.process_manager.shutdown_plugin(plugin);
        self.stop_companion(plugin);
    }

    fn stop_companion(&mut self, plugin: &str) {
        if self.companion_owners.contains(plugin) {
            self.send_request(PluginRequest::CompanionStop {
                owner: plugin.to_string(),
            });
        }
    }

    fn remove_plugin(&mut self, plugin: &str) {
        self.policy.remove_plugin(plugin);
        if let Some(policy) = &mut self.staged_policy {
            policy.remove_plugin(plugin);
        }
        if let Some(policy) = &mut self.teardown_policy {
            policy.remove_plugin(plugin);
        }
    }

    fn clear_policy(&mut self) {
        self.policy = RedPluginPolicy::default();
        self.staged_policy = None;
        self.teardown_policy = None;
        self.policy_phase = PolicyPhase::Active;
    }

    fn send_request(&mut self, request: PluginRequest) {
        if let Some(effects) = &mut self.staged_effects {
            effects.push(StagedHostEffect::Request(
                Box::new(request),
                self.generation.clone(),
            ));
        } else {
            self.dispatcher
                .send_scoped(request, self.generation.clone());
        }
    }

    fn schedule_timeout(&mut self, delay_ms: u64) -> String {
        let id = Uuid::new_v4().to_string();
        if let Some(effects) = &mut self.staged_effects {
            effects.push(StagedHostEffect::ScheduleTimeout {
                id: id.clone(),
                delay_ms,
            });
        } else {
            self.schedule_timeout_with_id(id.clone(), delay_ms);
        }
        id
    }

    fn cancel_timeout(&mut self, timer_id: &str) {
        if let Some(effects) = &mut self.staged_effects {
            effects.push(StagedHostEffect::CancelTimeout(timer_id.to_string()));
        } else {
            self.cancel_timeout_now(timer_id);
        }
    }

    fn schedule_timeout_with_id(&mut self, id: String, delay_ms: u64) {
        let expires_at = Instant::now() + Duration::from_millis(delay_ms);
        self.next_timeout_at = Some(
            self.next_timeout_at
                .map_or(expires_at, |next| next.min(expires_at)),
        );
        self.pending_timeouts
            .push(PendingTimeout { id, expires_at });
    }

    fn cancel_timeout_now(&mut self, timer_id: &str) {
        let mut removed_earliest = false;
        self.pending_timeouts.retain(|timeout| {
            let keep = timeout.id != timer_id;
            removed_earliest |= !keep && Some(timeout.expires_at) == self.next_timeout_at;
            keep
        });
        if removed_earliest {
            self.next_timeout_at = self
                .pending_timeouts
                .iter()
                .map(|timeout| timeout.expires_at)
                .min();
        }
    }

    fn poll_timer_callbacks(&mut self) -> Vec<PluginRequest> {
        let now = Instant::now();
        if self.next_timeout_at.is_none_or(|next| next > now) {
            return Vec::new();
        }

        let mut requests = Vec::new();
        let mut next_timeout_at: Option<Instant> = None;
        self.pending_timeouts.retain(|timeout| {
            if timeout.expires_at <= now {
                requests.push(PluginRequest::TimeoutCallback {
                    timer_id: timeout.id.clone(),
                });
                false
            } else {
                next_timeout_at = Some(
                    next_timeout_at.map_or(timeout.expires_at, |next| next.min(timeout.expires_at)),
                );
                true
            }
        });
        self.next_timeout_at = next_timeout_at;
        requests
    }
}

impl RedHost {
    fn log(&mut self, message: &str) {
        if let Some(effects) = &mut self.staged_effects {
            effects.push(StagedHostEffect::Log(message.to_string()));
        } else {
            log!("[PLUGIN] {}", message);
        }
    }

    fn begin_reload_replacement(&mut self, plugin: &str) {
        self.staged_replacement_start = self.staged_effects.as_ref().map(Vec::len);
        let staged = self
            .staged_policy
            .get_or_insert_with(|| self.policy.clone());
        let payload_schema = staged.payload_schemas.remove(plugin);
        staged.remove_plugin(plugin);
        if let Some(schema) = payload_schema {
            staged.payload_schemas.insert(plugin.to_string(), schema);
        }
        self.policy_phase = PolicyPhase::Replacement;
    }

    fn begin_reload_teardown(&mut self, _plugin: &str) {
        self.staged_teardown_start = self.staged_effects.as_ref().map(Vec::len);
        self.teardown_policy = Some(self.policy.clone());
        self.policy_phase = PolicyPhase::Teardown;
    }

    fn ensure_picker_owner(&self, plugin: &str, id: i32, action: &str) -> anyhow::Result<()> {
        let handle = PickerHandle::from_raw(id);
        if let Some(registration) = self.policy().picker_handlers.get(&handle) {
            anyhow::ensure!(
                registration.plugin == plugin,
                "`{action}` cannot mutate picker {id} owned by plugin `{}`",
                registration.plugin
            );
        }
        Ok(())
    }

    fn execute(&mut self, plugin: &str, action: &str, args: &[Value]) -> anyhow::Result<Value> {
        self.execute_with_handlers(plugin, action, args, None)
    }

    fn execute_with_handlers(
        &mut self,
        plugin: &str,
        action: &str,
        args: &[Value],
        handlers: Option<DialogHandlers<'_, '_>>,
    ) -> anyhow::Result<Value> {
        match action {
            "PublishIssue" => {
                let key = args.first().and_then(Value::as_str).unwrap_or_default();
                let message = args.get(1).and_then(Value::as_str).unwrap_or_default();
                let remedy = args.get(2).and_then(Value::as_str).unwrap_or_default();
                anyhow::ensure!(
                    !key.trim().is_empty() && key.len() <= 128,
                    "PublishIssue requires a key of 1..128 bytes"
                );
                anyhow::ensure!(
                    !message.trim().is_empty() && message.len() <= 1024,
                    "PublishIssue requires a message of 1..1024 bytes"
                );
                anyhow::ensure!(
                    !remedy.trim().is_empty() && remedy.len() <= 1024,
                    "PublishIssue requires an actionable remedy of 1..1024 bytes"
                );
                self.send_request(PluginRequest::Action(Action::PublishIssue {
                    owner: plugin.to_string(),
                    key: key.into(),
                    message: message.into(),
                    remedy: remedy.into(),
                }));
            }
            "ResolveIssue" => {
                let key = args.first().and_then(Value::as_str).unwrap_or_default();
                anyhow::ensure!(
                    !key.trim().is_empty() && key.len() <= 128,
                    "ResolveIssue requires a key of 1..128 bytes"
                );
                self.send_request(PluginRequest::Action(Action::ResolveIssue {
                    owner: plugin.to_string(),
                    key: key.into(),
                }));
            }
            "Print" => {
                let message = args.first().map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::Action(Action::Print(message)));
            }
            "PrintWarning" => {
                let message = args.first().map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::Action(Action::PrintWarning(message)));
            }
            "FilePicker" => {
                self.send_request(PluginRequest::Action(Action::FilePicker));
            }
            "ClearSearchHighlight" => {
                self.send_request(PluginRequest::Action(Action::ClearSearchHighlight));
            }
            "RefreshDiagnostics" => {
                self.send_request(PluginRequest::Action(Action::RefreshDiagnostics));
            }
            "Refresh" => {
                self.send_request(PluginRequest::Action(Action::Refresh));
            }
            "ShowDialog" => {
                self.send_request(PluginRequest::Action(Action::ShowDialog));
            }
            "CloseDialog" => {
                self.send_request(PluginRequest::Action(Action::CloseDialog));
            }
            "GoToDefinition" => {
                self.send_request(PluginRequest::Action(Action::GoToDefinition));
            }
            "Hover" => {
                self.send_request(PluginRequest::Action(Action::Hover));
            }
            "ShowLineDiagnostics" => {
                self.send_request(PluginRequest::Action(Action::ShowLineDiagnostics));
            }
            "ViewLogs" => {
                self.send_request(PluginRequest::Action(Action::ViewLogs));
            }
            "ListPlugins" => {
                self.send_request(PluginRequest::Action(Action::ListPlugins));
            }
            "OpenThemeBrowser" => {
                let handle = self.allocate_picker_handle();
                let policy = self.policy_mut();
                policy.picker_handlers.insert(
                    handle,
                    PickerRegistration {
                        plugin: plugin.to_string(),
                        handlers: PickerHandlers::default(),
                    },
                );
                self.send_request(PluginRequest::Action(Action::ThemeBrowser(
                    crate::action::ThemeBrowserAction::Open(Some(handle)),
                )));
                return Ok(Value::Int(i64::from(handle.get())));
            }
            "PreviewTheme" => {
                let theme_name = args.first().map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::Action(Action::PreviewTheme(theme_name)));
            }
            "SetTheme" => {
                let theme_name = args.first().map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::Action(Action::SetTheme(theme_name)));
            }
            "AgentNewSession" => {
                let cwd = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| PathBuf::from("."), PathBuf::from);
                self.send_request(PluginRequest::AgentNewSession { cwd });
            }
            "AgentResumeSession" => {
                let cwd = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| PathBuf::from("."), PathBuf::from);
                let session_id = args
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentResumeSession requires a session id"))?
                    .to_string();
                self.send_request(PluginRequest::AgentResumeSession { cwd, session_id });
            }
            "AgentSwitchSession" => {
                let cwd = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| PathBuf::from("."), PathBuf::from);
                let session_id = args
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentSwitchSession requires a session id"))?
                    .to_string();
                let resume = args.get(2).and_then(red_value_to_bool).unwrap_or(false);
                self.send_request(PluginRequest::AgentSwitchSession {
                    cwd,
                    session_id,
                    resume,
                });
            }
            "AgentPrompt" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentPrompt requires a session id"))?
                    .to_string();
                let text = args.get(1).map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::AgentPrompt { session_id, text });
            }
            "AgentPromptWithContext" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentPromptWithContext requires a session id"))?
                    .to_string();
                let text = args.get(1).map(value_to_string).unwrap_or_default();
                let context = args
                    .get(2)
                    .map(Value::to_host_json)
                    .unwrap_or(serde_json::Value::Null);
                let uri = context
                    .get("uri")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("red-buffer://active")
                    .to_string();
                let context = context
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.send_request(PluginRequest::AgentPromptWithContext {
                    session_id,
                    text,
                    uri,
                    context,
                });
            }
            "AgentSubmit" => {
                let text = args.first().map(value_to_string).unwrap_or_default();
                let transcript = args.get(1).map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::AgentSubmit { text, transcript });
            }
            "AgentStop" => self.send_request(PluginRequest::AgentStop),
            "AgentSendQueued" => {
                let transcript = args.first().map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::AgentSendQueued { transcript });
            }
            "AgentDiscardQueued" => self.send_request(PluginRequest::AgentDiscardQueued),
            "AgentReset" => {
                let start = args.first().and_then(Value::as_bool).unwrap_or(false);
                self.send_request(PluginRequest::AgentReset { start });
            }
            "AgentPrepare" => self.send_request(PluginRequest::AgentPrepare),
            "AgentResolveInterruption" => {
                let choice = args.first().map(value_to_string).unwrap_or_default();
                let transcript = args.get(1).map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::AgentResolveInterruption { choice, transcript });
            }
            "AgentCancel" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentCancel requires a session id"))?
                    .to_string();
                self.send_request(PluginRequest::AgentCancel { session_id });
            }
            "AgentCloseSession" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentCloseSession requires a session id"))?
                    .to_string();
                self.send_request(PluginRequest::AgentCloseSession { session_id });
            }
            "AgentArchiveSession" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentArchiveSession requires a session id"))?
                    .to_string();
                self.send_request(PluginRequest::AgentArchiveSession { session_id });
            }
            "AgentForgetSession" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AgentForgetSession requires a session id"))?
                    .to_string();
                self.send_request(PluginRequest::AgentForgetSession { session_id });
            }
            "AgentPermissionResponse" => {
                let request_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        anyhow::anyhow!("AgentPermissionResponse requires a request id")
                    })?
                    .to_string();
                let option_id = args
                    .get(/*index*/ 1)
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                self.send_request(PluginRequest::AgentPermissionResponse {
                    request_id,
                    option_id,
                });
            }
            "RevertTransaction" => {
                let transaction_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("RevertTransaction requires an id"))?
                    .to_string();
                self.send_request(PluginRequest::Action(Action::RevertTransaction(
                    transaction_id,
                )));
            }
            "SetCursorPosition" => {
                let x = args.first().and_then(value_to_u64).unwrap_or(0) as usize;
                let y = args.get(1).and_then(value_to_u64).unwrap_or(0) as usize;
                let jump = args.get(2).and_then(Value::as_bool).unwrap_or(false);
                self.send_request(PluginRequest::SetCursorPosition { x, y, jump });
            }
            "CloseScratchBuffer" => {
                let buffer_index = args
                    .first()
                    .and_then(value_to_u64)
                    .and_then(|index| usize::try_from(index).ok())
                    .ok_or_else(|| anyhow::anyhow!("CloseScratchBuffer requires a buffer index"))?;
                self.send_request(PluginRequest::CloseScratchBuffer {
                    plugin: plugin.to_string(),
                    buffer_index,
                });
            }
            "SetStorage" => {
                let key = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SetStorage requires a storage key"))?
                    .to_string();
                let value = args
                    .get(1)
                    .map(Value::to_host_json)
                    .unwrap_or(serde_json::Value::Null);
                self.send_request(PluginRequest::SetPluginStorage {
                    plugin: plugin.to_string(),
                    key,
                    value,
                });
            }
            "SetDecorations" => {
                let namespace = args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("default")
                    .to_string();
                let decorations = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<Decoration>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::SetDecorations {
                    namespace,
                    decorations,
                });
            }
            "ClearDecorations" => {
                let namespace = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| "default".to_string(), str::to_string);
                self.send_request(PluginRequest::ClearDecorations { namespace });
            }
            "SetGutterSigns" => {
                let namespace = args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("default")
                    .to_string();
                let signs = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<GutterSign>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::SetGutterSigns { namespace, signs });
            }
            "ClearGutterSigns" => {
                let namespace = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| "default".to_string(), str::to_string);
                self.send_request(PluginRequest::ClearGutterSigns { namespace });
            }
            "OpenPicker" => {
                let title = Some(red_required_string(args, 0, "OpenPicker")?.to_string());
                let values = red_required_value_array(args, 1, "OpenPicker")?;
                let items = values
                    .iter()
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<PickerItem>)
                    .collect::<Result<Vec<_>, _>>()?;
                let options = args
                    .get(2)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<PickerOptions>)
                    .transpose()?
                    .unwrap_or_default();
                let handlers = DialogHandlers::picker(handlers, args.get(3), action)?;
                let handle = self.allocate_picker_handle();
                self.policy_mut().picker_handlers.insert(
                    handle,
                    PickerRegistration {
                        plugin: plugin.to_string(),
                        handlers,
                    },
                );
                self.send_request(PluginRequest::OpenCallbackPicker {
                    owner: plugin.to_string(),
                    handle,
                    title,
                    items,
                    options,
                });
                return Ok(Value::Int(i64::from(handle.get())));
            }
            "OpenConfirm" => {
                let title = red_required_string(args, 0, "OpenConfirm")?.to_string();
                let message = red_required_string(args, 1, "OpenConfirm")?.to_string();
                let handlers = DialogHandlers::picker(handlers, args.get(2), action)?;
                let options = args
                    .get(3)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<crate::ui::ConfirmationOptions>)
                    .transpose()?
                    .unwrap_or_default();
                let handle = self.allocate_picker_handle();
                self.policy_mut().picker_handlers.insert(
                    handle,
                    PickerRegistration {
                        plugin: plugin.to_string(),
                        handlers,
                    },
                );
                self.send_request(PluginRequest::OpenCallbackConfirmation {
                    owner: plugin.to_string(),
                    handle,
                    title,
                    message,
                    options,
                });
                return Ok(Value::Int(i64::from(handle.get())));
            }
            "OpenDynamicPicker" => {
                let title = args.first().and_then(Value::as_str).map(str::to_string);
                let id = args.get(1).and_then(value_to_i32).unwrap_or(1);
                let items = args
                    .get(2)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<PickerItem>>)
                    .transpose()?
                    .unwrap_or_default();
                let options = args
                    .get(3)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<PickerOptions>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::OpenDynamicPicker {
                    title,
                    id,
                    items,
                    options,
                });
            }
            "OpenAgentComposer" => {
                let title = args.first().and_then(Value::as_str).map(str::to_string);
                let id = args.get(1).and_then(value_to_i32).unwrap_or(1);
                let query = args.get(2).map(value_to_string).unwrap_or_default();
                let history = args
                    .get(3)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<String>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::OpenAgentComposer {
                    owner: plugin.to_string(),
                    title,
                    id,
                    query,
                    history,
                });
            }
            "OpenComposer" => {
                let title = Some(red_required_string(args, 0, "OpenComposer")?.to_string());
                let query = red_required_string(args, 1, "OpenComposer")?.to_string();
                let history = args
                    .get(2)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<String>>)
                    .transpose()?
                    .unwrap_or_default();
                let handlers = DialogHandlers::composer(handlers, args.get(3), action)?;
                let handle = self.allocate_composer_handle();
                self.policy_mut().composer_handlers.insert(
                    handle,
                    ComposerRegistration {
                        plugin: plugin.to_string(),
                        handlers,
                    },
                );
                self.send_request(PluginRequest::OpenCallbackComposer {
                    owner: plugin.to_string(),
                    handle,
                    title,
                    query,
                    history,
                });
                return Ok(Value::Int(i64::from(handle.get())));
            }
            "OpenInput" => {
                let title = red_required_string(args, 0, "OpenInput")?.to_string();
                let initial = red_required_string(args, 1, "OpenInput")?.to_string();
                let handlers = DialogHandlers::composer(handlers, args.get(2), action)?;
                let handle = self.allocate_composer_handle();
                self.policy_mut().composer_handlers.insert(
                    handle,
                    ComposerRegistration {
                        plugin: plugin.to_string(),
                        handlers,
                    },
                );
                self.send_request(PluginRequest::OpenCallbackInput {
                    owner: plugin.to_string(),
                    handle,
                    title,
                    initial,
                });
                return Ok(Value::Int(i64::from(handle.get())));
            }
            "UpdatePickerItems" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "UpdatePickerItems")?;
                let items = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<PickerItem>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdatePickerItems { id, items });
            }
            "UpdatePickerQuery" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "UpdatePickerQuery")?;
                let query = args.get(1).map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::UpdatePickerQuery { id, query });
            }
            "UpdatePickerSelection" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "UpdatePickerSelection")?;
                let selection = args.get(1).map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::UpdatePickerSelection { id, selection });
            }
            "UpdatePickerStatus" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "UpdatePickerStatus")?;
                let status = args.get(1).map(value_to_string);
                self.send_request(PluginRequest::UpdatePickerStatus { id, status });
            }
            "UpdatePickerBadges" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "UpdatePickerBadges")?;
                let badges = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<String>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdatePickerBadges { id, badges });
            }
            "UpdatePickerBusy" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "UpdatePickerBusy")?;
                let busy = args.get(1).and_then(Value::as_bool).unwrap_or(false);
                self.send_request(PluginRequest::UpdatePickerBusy { id, busy });
            }
            "ClosePicker" => {
                let id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.ensure_picker_owner(plugin, id, "ClosePicker")?;
                self.send_request(PluginRequest::ClosePicker { id });
            }
            "OpenLocation" => {
                let location = args
                    .first()
                    .map(Value::to_host_json)
                    .map(serde_json::from_value)
                    .transpose()?
                    .ok_or_else(|| anyhow::anyhow!("OpenLocation requires a location object"))?;
                let target = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::OpenLocation { location, target });
            }
            "OpenBuffer" => {
                let name = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("OpenBuffer requires a buffer name"))?
                    .to_string();
                self.send_request(PluginRequest::Action(Action::OpenBuffer(name)));
            }
            "OpenBufferById" => {
                let id = args
                    .first()
                    .and_then(value_to_u64)
                    .ok_or_else(|| anyhow::anyhow!("OpenBufferById requires a buffer ID"))?;
                self.send_request(PluginRequest::Action(Action::OpenBufferById(id)));
            }
            "WatchDirectory" => {
                let path = args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or(".")
                    .to_string();
                let watch_id = args.get(1).and_then(value_to_i32).unwrap_or(1);
                let recursive = args.get(2).and_then(Value::as_bool).unwrap_or(false);
                let interval_ms = args.get(3).and_then(value_to_u64).unwrap_or(250);
                self.send_request(PluginRequest::WatchDirectory {
                    path,
                    watch_id,
                    recursive,
                    interval_ms,
                });
            }
            "UnwatchDirectory" => {
                let watch_id = args.first().and_then(value_to_i32).unwrap_or(1);
                self.send_request(PluginRequest::UnwatchDirectory { watch_id });
            }
            "CreateOverlay" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CreateOverlay requires an overlay id"))?
                    .to_string();
                let config = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<OverlayConfig>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::CreateOverlay { id, config });
            }
            "UpdateOverlay" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("UpdateOverlay requires an overlay id"))?
                    .to_string();
                let lines = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdateOverlay { id, lines });
            }
            "UpdateOverlayBusy" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("UpdateOverlayBusy requires an overlay id"))?
                    .to_string();
                let busy = args.get(1).and_then(Value::as_bool).unwrap_or(false);
                self.send_request(PluginRequest::UpdateOverlayBusy { id, busy });
            }
            "RemoveOverlay" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("RemoveOverlay requires an overlay id"))?
                    .to_string();
                self.send_request(PluginRequest::RemoveOverlay { id });
            }
            "CreateWindowBar" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CreateWindowBar requires a bar id"))?
                    .to_string();
                let config = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<WindowBarConfig>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::CreateWindowBar { id, config });
            }
            "UpdateWindowBar" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("UpdateWindowBar requires a bar id"))?
                    .to_string();
                let window_id = args
                    .get(1)
                    .and_then(value_to_u64)
                    .ok_or_else(|| anyhow::anyhow!("UpdateWindowBar requires a window id"))?;
                let segments = args
                    .get(2)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<WindowBarSegment>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdateWindowBar {
                    id,
                    window_id,
                    segments,
                });
            }
            "CloseWindowBar" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CloseWindowBar requires a bar id"))?
                    .to_string();
                let window_id = args.get(1).and_then(value_to_u64);
                self.send_request(PluginRequest::CloseWindowBar { id, window_id });
            }
            "OpenWorkspace" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("OpenWorkspace requires a workspace id"))?
                    .to_string();
                let config = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<WorkspaceConfig>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::OpenWorkspace { id, config });
            }
            "UpdateWorkspace" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("UpdateWorkspace requires a workspace id"))?
                    .to_string();
                let model = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<WorkspaceModel>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdateWorkspace { id, model });
            }
            "CloseWorkspace" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CloseWorkspace requires a workspace id"))?
                    .to_string();
                self.send_request(PluginRequest::CloseWorkspace { id });
            }
            "CreatePanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CreatePanel requires a panel id"))?
                    .to_string();
                let config = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<PanelConfig>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::CreatePanel { id, config });
            }
            "UpdatePanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("UpdatePanel requires a panel id"))?
                    .to_string();
                let rows = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<PanelRow>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdatePanel { id, rows });
            }
            "UpdateTreePanel" => {
                let id = red_required_string(args, 0, "UpdateTreePanel")?.to_string();
                let spec = args
                    .get(1)
                    .ok_or_else(|| anyhow::anyhow!("UpdateTreePanel requires a tree"))?;
                let spec = serde_json::from_value::<TreePanelSpec>(spec.to_host_json())?;
                let model = TreePanelModel::new(spec)?;
                self.send_request(PluginRequest::UpdateTreePanel { id, model });
            }
            "OpenPanelSearch" => {
                let id = red_required_string(args, 0, "OpenPanelSearch")?.to_string();
                let initial = red_required_string(args, 1, "OpenPanelSearch")?.to_string();
                let prefix = red_required_string(args, 2, "OpenPanelSearch")?.to_string();
                self.send_request(PluginRequest::OpenPanelSearch {
                    id,
                    initial,
                    prefix,
                });
            }
            "UpdatePanelSearch" => {
                let id = red_required_string(args, 0, "UpdatePanelSearch")?.to_string();
                let status = red_required_string(args, 1, "UpdatePanelSearch")?.to_string();
                self.send_request(PluginRequest::UpdatePanelSearch { id, status });
            }
            "SetPanelStatus" => {
                let id = red_required_string(args, 0, "SetPanelStatus")?.to_string();
                let status = red_required_string(args, 1, "SetPanelStatus")?.to_string();
                self.send_request(PluginRequest::SetPanelStatus { id, status });
            }
            "CancelGitStatus" | "CancelWorkspaceSearch" => {
                let request_id = RequestId::from_raw(
                    args.first()
                        .and_then(value_to_u64)
                        .and_then(|value| i64::try_from(value).ok())
                        .ok_or_else(|| anyhow::anyhow!("{action} requires a request id"))?,
                );
                if let Some(pending) = self.policy().pending_requests.get(&request_id) {
                    anyhow::ensure!(
                        pending.callback.plugin() == plugin,
                        "cannot cancel another plugin's request"
                    );
                    let cancellation = match (action, pending.request.as_str()) {
                        ("CancelGitStatus", "GetGitStatus") => {
                            PluginRequest::CancelGitStatus { request_id }
                        }
                        ("CancelWorkspaceSearch", "SearchWorkspaceContent") => {
                            PluginRequest::CancelWorkspaceSearch { request_id }
                        }
                        _ => anyhow::bail!("request type does not match {action}"),
                    };
                    self.policy_mut().pending_requests.remove(&request_id);
                    self.send_request(cancellation);
                }
            }
            "KeepPanelSearch" => {
                let id = red_required_string(args, 0, "KeepPanelSearch")?.to_string();
                self.send_request(PluginRequest::KeepPanelSearch { id });
            }
            "ClosePanelSearch" => {
                let id = red_required_string(args, 0, "ClosePanelSearch")?.to_string();
                self.send_request(PluginRequest::ClosePanelSearch { id });
            }
            "InvalidateWorkspacePaths" => {
                let path = red_required_string(args, 0, "InvalidateWorkspacePaths")?.to_string();
                self.send_request(PluginRequest::InvalidateWorkspacePaths { path });
            }
            "CreateTextPanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CreateTextPanel requires a panel id"))?
                    .to_string();
                let config = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<PanelConfig>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::CreateTextPanel { id, config });
            }
            "UpdateTextPanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("UpdateTextPanel requires a panel id"))?
                    .to_string();
                let blocks = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<TextPanelBlock>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::UpdateTextPanel { id, blocks });
            }
            "SetTextPanelActions" => {
                let id = red_required_string(args, 0, "SetTextPanelActions")?.to_string();
                let actions = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<super::TextPanelHeaderAction>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::SetTextPanelActions { id, actions });
            }
            "AppendTextPanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AppendTextPanel requires a panel id"))?
                    .to_string();
                let block_id = args
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("AppendTextPanel requires a block id"))?
                    .to_string();
                let delta = args.get(2).map(value_to_string).unwrap_or_default();
                self.send_request(PluginRequest::AppendTextPanel {
                    id,
                    block_id,
                    delta,
                });
            }
            "FocusTextPanelComposer" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("FocusTextPanelComposer requires a panel id"))?
                    .to_string();
                self.send_request(PluginRequest::FocusTextPanelComposer { id });
            }
            "SetTextPanelComposerState" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        anyhow::anyhow!("SetTextPanelComposerState requires a panel id")
                    })?
                    .to_string();
                let enabled = args.get(1).and_then(Value::as_bool).unwrap_or(true);
                let status = args.get(2).and_then(Value::as_str).map(str::to_string);
                self.send_request(PluginRequest::SetTextPanelComposerState {
                    id,
                    enabled,
                    status,
                });
            }
            "EnterTextPanelContext" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("EnterTextPanelContext requires a panel id"))?
                    .to_string();
                let placeholder = args
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("EnterTextPanelContext requires a placeholder"))?
                    .to_string();
                let options = args
                    .get(2)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<crate::plugin::TextPanelContextOptions>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::EnterTextPanelContext {
                    id,
                    placeholder,
                    options,
                });
            }
            "ExitTextPanelContext" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("ExitTextPanelContext requires a panel id"))?
                    .to_string();
                self.send_request(PluginRequest::ExitTextPanelContext { id });
            }
            "SetTextPanelPreview" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SetTextPanelPreview requires a panel id"))?
                    .to_string();
                let preview = match args.get(1).map(Value::to_host_json) {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(serde_json::from_value::<crate::plugin::TextPanelPreview>(
                        value,
                    )?),
                };
                self.send_request(PluginRequest::SetTextPanelPreview { id, preview });
            }
            "SetTextPanelComposerHistory" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        anyhow::anyhow!("SetTextPanelComposerHistory requires a panel id")
                    })?
                    .to_string();
                let history = args
                    .get(1)
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<Vec<String>>)
                    .transpose()?
                    .unwrap_or_default();
                self.send_request(PluginRequest::SetTextPanelComposerHistory { id, history });
            }
            "SetTextPanelHeaderDetail" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SetTextPanelHeaderDetail requires a panel id"))?
                    .to_string();
                let detail = match args.get(1).map(Value::to_host_json) {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(serde_json::from_value(value)?),
                };
                self.send_request(PluginRequest::SetTextPanelHeaderDetail { id, detail });
            }
            "SetTextPanelStatus" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SetTextPanelStatus requires a panel id"))?
                    .to_string();
                let status = match args.get(1).map(Value::to_host_json) {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(serde_json::from_value::<TextPanelStatus>(value)?),
                };
                self.send_request(PluginRequest::SetTextPanelStatus { id, status });
            }
            "ClearTextPanelComposer" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("ClearTextPanelComposer requires a panel id"))?
                    .to_string();
                self.send_request(PluginRequest::ClearTextPanelComposer { id });
            }
            "SelectPanelRow" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SelectPanelRow requires a panel id"))?
                    .to_string();
                let row_id = args
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SelectPanelRow requires a row id"))?
                    .to_string();
                self.send_request(PluginRequest::SelectPanelRow { id, row_id });
            }
            "FocusPanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("FocusPanel requires a panel id"))?
                    .to_string();
                self.send_request(PluginRequest::FocusPanel { id });
            }
            "RestorePanelFocus" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("RestorePanelFocus requires a panel id"))?
                    .to_string();
                self.send_request(PluginRequest::RestorePanelFocus { id });
            }
            "FocusEditor" => {
                self.send_request(PluginRequest::FocusEditor);
            }
            "SetPanelVisible" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("SetPanelVisible requires a panel id"))?
                    .to_string();
                let visible = args.get(1).and_then(Value::as_bool).unwrap_or(true);
                self.send_request(PluginRequest::SetPanelVisible { id, visible });
            }
            "ClosePanel" => {
                let id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("ClosePanel requires a panel id"))?
                    .to_string();
                self.send_request(PluginRequest::ClosePanel { id });
            }
            "MonotonicTime" => {
                return Ok(Value::Int(
                    i64::try_from(
                        MONOTONIC_EPOCH
                            .get_or_init(Instant::now)
                            .elapsed()
                            .as_millis(),
                    )
                    .unwrap_or(i64::MAX),
                ));
            }
            "SpawnProcess" => {
                anyhow::ensure!(
                    self.staged_effects.is_none(),
                    "SpawnProcess is not allowed while a plugin reload is being staged"
                );
                let options = args
                    .first()
                    .map(Value::to_host_json)
                    .map(serde_json::from_value::<ProcessSpawnOptions>)
                    .transpose()?
                    .ok_or_else(|| anyhow::anyhow!("SpawnProcess requires process options"))?;
                return self
                    .process_manager
                    .spawn(plugin, options)
                    .map(Value::String);
            }
            "KillProcess" => {
                anyhow::ensure!(
                    self.staged_effects.is_none(),
                    "KillProcess is not allowed while a plugin reload is being staged"
                );
                let process_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("KillProcess requires a process id"))?;
                self.process_manager.kill(plugin, process_id)?;
            }
            "RecordCursorMoved" => {
                let event = first_json(args)?;
                let message = format!(
                    "cursor:{}:{},{}->{},{}:{}",
                    json_str(&event, "cause"),
                    json_usize_at(&event, &["from", "x"]),
                    json_usize_at(&event, &["from", "y"]),
                    json_usize_at(&event, &["to", "x"]),
                    json_usize_at(&event, &["to", "y"]),
                    json_str(&event, "mode")
                );
                self.send_request(PluginRequest::Action(Action::Print(message)));
            }
            "RecordModeChanged" => {
                let event = first_json(args)?;
                let message = format!(
                    "mode:{}:{}->{}",
                    json_str(&event, "cause"),
                    json_str(&event, "from"),
                    json_str(&event, "to")
                );
                self.send_request(PluginRequest::Action(Action::Print(message)));
            }
            "RecordSearchHighlighted" => {
                let event = first_json(args)?;
                let message = format!(
                    "search:{}:{}:{}",
                    json_str(&event, "source"),
                    json_str(&event, "term"),
                    json_str(&event, "direction")
                );
                self.send_request(PluginRequest::Action(Action::Print(message)));
            }
            "RecordSearchCleared" => {
                let event = first_json(args)?;
                let message = format!("cleared:{}", json_str(&event, "term"));
                self.send_request(PluginRequest::Action(Action::Print(message)));
            }
            "SetTimeout" => {
                let delay_ms = args.first().and_then(value_to_u64).unwrap_or(0);
                let id = self.schedule_timeout(delay_ms);
                return Ok(Value::String(id));
            }
            "CancelTimeout" => {
                let timer_id = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CancelTimeout requires a timer id"))?;
                self.cancel_timeout(timer_id);
            }
            other => {
                anyhow::bail!("unsupported Red host action `{other}`");
            }
        }

        Ok(Value::Unit)
    }

    fn start_request(
        &mut self,
        plugin: &str,
        action: &str,
        args: &[Value],
        callback: Handler,
    ) -> anyhow::Result<RequestId> {
        let request_id = self.allocate_request_id();
        self.policy_mut().pending_requests.insert(
            request_id,
            PendingRequest {
                callback,
                request: action.to_string(),
            },
        );
        if let Err(error) = self.request(plugin, request_id, action, args) {
            self.policy_mut().pending_requests.remove(&request_id);
            return Err(error);
        }
        Ok(request_id)
    }

    fn request(
        &mut self,
        plugin: &str,
        request_id: RequestId,
        action: &str,
        args: &[Value],
    ) -> anyhow::Result<()> {
        if self
            .fixture
            .as_mut()
            .is_some_and(|f| f.defer_request(request_id, action))
        {
            return Ok(());
        }
        let request = match action {
            "GetViewportLayout" => PluginRequest::GetViewportLayout { request_id },
            "InlayHints" => {
                let range = args
                    .first()
                    .map(Value::to_host_json)
                    .map(serde_json::from_value)
                    .transpose()?;
                PluginRequest::InlayHints { request_id, range }
            }
            "GetEditorInfo" => PluginRequest::EditorInfo(request_id),
            "EditHistory" => PluginRequest::EditHistory {
                request_id,
                scope: args.first().and_then(Value::as_str).map(str::to_string),
            },
            "AgentReadDefaultModel" => PluginRequest::AgentModelRequest {
                request_id,
                request: crate::agent_backend::types::ModelQuery::ReadDefault {
                    cwd: crate::utils::get_workspace_path(),
                },
            },
            "AgentListModels" => PluginRequest::AgentModelRequest {
                request_id,
                request: crate::agent_backend::types::ModelQuery::List,
            },
            "AgentListSessions" => {
                let cwd = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| PathBuf::from("."), PathBuf::from);
                let scope = match args.get(1).and_then(Value::as_str).unwrap_or("red") {
                    "red" => crate::agent_backend::types::SessionScope::Red,
                    "workspace" => crate::agent_backend::types::SessionScope::Workspace,
                    "all" => crate::agent_backend::types::SessionScope::All,
                    value => anyhow::bail!("unknown Agent session scope `{value}`"),
                };
                let query = args.get(2).map(value_to_string).unwrap_or_default();
                let search_contents = args.get(4).and_then(Value::as_bool).unwrap_or(false);
                let exclude_session_id = args
                    .get(3)
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                PluginRequest::AgentSessionRequest {
                    request_id,
                    request: crate::agent_backend::types::SessionQuery {
                        cwd,
                        scope,
                        query,
                        exclude_session_id,
                        search_contents,
                    },
                }
            }
            "AgentReadSessionPreview" => {
                let cwd = args
                    .first()
                    .and_then(Value::as_str)
                    .map_or_else(|| PathBuf::from("."), PathBuf::from);
                let session_id = args
                    .get(1)
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!("AgentReadSessionPreview requires a session id")
                    })?
                    .to_string();
                PluginRequest::AgentSessionPreview {
                    request_id,
                    request: crate::agent_backend::types::SessionPreviewRequest { cwd, session_id },
                }
            }
            "AgentSetModel" => {
                let session_id = args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let selection = args
                    .get(1)
                    .map(Value::to_host_json)
                    .ok_or_else(|| anyhow::anyhow!("AgentSetModel requires a model selection"))?;
                PluginRequest::AgentModelRequest {
                    request_id,
                    request: crate::agent_backend::types::ModelQuery::Set {
                        session_id,
                        selection: serde_json::from_value(selection)?,
                    },
                }
            }
            "GenerateCommitMessage" => {
                let cwd = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("GenerateCommitMessage requires a cwd"))?;
                let context = args
                    .get(1)
                    .map(Value::to_host_json)
                    .ok_or_else(|| anyhow::anyhow!("GenerateCommitMessage requires context"))?;
                PluginRequest::GenerateCommitMessage {
                    request_id,
                    cwd: PathBuf::from(cwd),
                    branch: json_str(&context, "branch").to_string(),
                    staged_diff: json_str(&context, "staged_diff").to_string(),
                    recent_commits: json_str(&context, "recent_commits").to_string(),
                }
            }
            "GetCursorPosition" => PluginRequest::GetCursorPosition { request_id },
            "GetCursorDisplayColumn" => PluginRequest::GetCursorDisplayColumn { request_id },
            "GetBufferText" => {
                let start_line = args
                    .first()
                    .and_then(value_to_u64)
                    .and_then(|line| usize::try_from(line).ok());
                let end_line = args
                    .get(1)
                    .and_then(value_to_u64)
                    .and_then(|line| usize::try_from(line).ok());
                PluginRequest::GetBufferText {
                    request_id,
                    start_line,
                    end_line,
                }
            }
            "GetSelection" => PluginRequest::GetSelection { request_id },
            "GetAgentContext" => PluginRequest::GetAgentContext { request_id },
            "OpenScratchBuffer" => {
                let commands = args
                    .get(2)
                    .map(Value::to_host_json)
                    .unwrap_or(serde_json::Value::Null);
                PluginRequest::OpenScratchBuffer {
                    request_id,
                    plugin: plugin.to_string(),
                    name: args.first().map(value_to_string).unwrap_or_default(),
                    text: args.get(1).map(value_to_string).unwrap_or_default(),
                    syntax: commands
                        .get("syntax")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    submit_command: commands
                        .get("submit")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    cancel_command: commands
                        .get("cancel")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                }
            }
            "OpenReadonlySplit" => {
                let preview = args
                    .first()
                    .map(Value::to_host_json)
                    .ok_or_else(|| anyhow::anyhow!("OpenReadonlySplit requires a preview"))?;
                let field = |key: &str| {
                    preview
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                let name = field("name");
                let key = field("key");
                anyhow::ensure!(!key.is_empty(), "OpenReadonlySplit requires a nonempty key");
                anyhow::ensure!(
                    preview["text"].is_string(),
                    "OpenReadonlySplit requires text"
                );
                PluginRequest::OpenReadonlySplit {
                    request_id,
                    key: format!("{plugin}:{key}"),
                    name: if name.is_empty() {
                        "[preview]".to_string()
                    } else {
                        name
                    },
                    text: field("text"),
                    line: preview
                        .get("line")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|line| usize::try_from(line).ok())
                        .unwrap_or(0),
                    syntax: preview
                        .get("syntax")
                        .and_then(serde_json::Value::as_str)
                        .filter(|syntax| !syntax.is_empty())
                        .map(str::to_string),
                    side: preview
                        .get("side")
                        .and_then(serde_json::Value::as_str)
                        .filter(|side| !side.is_empty())
                        .map(str::to_string),
                }
            }
            "GetConfig" => PluginRequest::GetConfig {
                request_id,
                key: args.first().and_then(Value::as_str).map(str::to_string),
            },
            "GetStorage" => {
                let key = args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("GetStorage requires a storage key"))?
                    .to_string();
                PluginRequest::GetPluginStorage {
                    plugin: plugin.to_string(),
                    key,
                    request_id,
                }
            }
            "GetEditorState" => PluginRequest::GetEditorState { request_id },
            "RestoreEditorState" => {
                let snapshot = args
                    .first()
                    .map(Value::to_host_json)
                    .map(serde_json::from_value)
                    .transpose()?
                    .ok_or_else(|| anyhow::anyhow!("RestoreEditorState requires a snapshot"))?;
                PluginRequest::RestoreEditorState {
                    request_id,
                    snapshot,
                }
            }
            "GetWindows" => PluginRequest::GetWindows { request_id },
            "DocumentSymbols" => {
                let buffer_index = args
                    .first()
                    .and_then(value_to_u64)
                    .and_then(|index| usize::try_from(index).ok());
                PluginRequest::DocumentSymbols {
                    request_id,
                    buffer_index,
                }
            }
            "WorkspaceSymbols" => PluginRequest::WorkspaceSymbols {
                request_id,
                query: args.first().map(value_to_query_string).unwrap_or_default(),
            },
            "References" => PluginRequest::References {
                request_id,
                include_declaration: args.first().and_then(Value::as_bool).unwrap_or(true),
            },
            "ResolveThemeStyle" => {
                let spec = args
                    .first()
                    .map(Value::to_host_json)
                    .map(serde_json::from_value)
                    .transpose()?
                    .ok_or_else(|| anyhow::anyhow!("ResolveThemeStyle requires a style spec"))?;
                PluginRequest::ResolveThemeStyle { request_id, spec }
            }
            "ListRuntimeAssets" => {
                let kind = match args.first().and_then(Value::as_str).unwrap_or("themes") {
                    "plugin" | "plugins" => RuntimeAssetKind::Plugin,
                    "theme" | "themes" => RuntimeAssetKind::Theme,
                    other => anyhow::bail!("unsupported runtime asset kind: {other}"),
                };
                PluginRequest::ListRuntimeAssets { kind, request_id }
            }
            "GetTextDisplayWidth" => PluginRequest::GetTextDisplayWidth {
                request_id,
                text: args.first().map(value_to_string).unwrap_or_default(),
            },
            "CharIndexToDisplayColumn" => PluginRequest::CharIndexToDisplayColumn {
                request_id,
                x: args.first().and_then(value_to_u64).unwrap_or(0) as usize,
                y: args.get(1).and_then(value_to_u64).unwrap_or(0) as usize,
            },
            "DisplayColumnToCharIndex" => PluginRequest::DisplayColumnToCharIndex {
                request_id,
                column: args.first().and_then(value_to_u64).unwrap_or(0) as usize,
                y: args.get(1).and_then(value_to_u64).unwrap_or(0) as usize,
            },
            "ListDirectory" => PluginRequest::ListDirectory {
                path: args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or(".")
                    .to_string(),
                request_id,
            },
            "SearchWorkspacePaths" => PluginRequest::SearchWorkspacePaths {
                path: red_required_string(args, 0, "SearchWorkspacePaths")?.to_string(),
                query: red_required_string(args, 1, "SearchWorkspacePaths")?.to_string(),
                directories_only: args.get(2).and_then(Value::as_bool).unwrap_or(false),
                request_id,
            },
            "SearchWorkspaceContent" => PluginRequest::SearchWorkspaceContent {
                options: serde_json::from_value(Value::to_host_json(
                    args.first().ok_or_else(|| {
                        anyhow::anyhow!("SearchWorkspaceContent requires options")
                    })?,
                ))?,
                request_id,
            },
            "GetGitStatus" => PluginRequest::GetGitStatus {
                path: args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or(".")
                    .to_string(),
                request_id,
            },
            "FileOperation" => PluginRequest::FileOperation {
                operation: args
                    .first()
                    .map(Value::to_host_json)
                    .unwrap_or(serde_json::Value::Null),
                request_id,
            },
            "CompanionCall" => PluginRequest::CompanionCall {
                owner: plugin.to_string(),
                method: args
                    .first()
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("CompanionCall requires a method"))?
                    .to_string(),
                params: args
                    .get(1)
                    .map(Value::to_host_json)
                    .unwrap_or(serde_json::Value::Null),
                timeout_ms: args.get(2).and_then(value_to_u64),
                request_id,
            },
            "DocumentSnapshot" => PluginRequest::DocumentSnapshot {
                path: args.first().and_then(Value::as_str).map(str::to_string),
                request_id,
            },
            "DocumentApply" => {
                let options = args
                    .first()
                    .map(Value::to_host_json)
                    .ok_or_else(|| anyhow::anyhow!("DocumentApply requires options"))?;
                PluginRequest::DocumentApply {
                    owner: plugin.to_string(),
                    path: options
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    expected_revision: options
                        .get("expected_revision")
                        .and_then(serde_json::Value::as_u64)
                        .ok_or_else(|| {
                            anyhow::anyhow!("DocumentApply requires expected_revision")
                        })?,
                    label: options
                        .get("label")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("plugin edit")
                        .to_string(),
                    edits: serde_json::from_value(
                        options
                            .get("edits")
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("DocumentApply requires edits"))?,
                    )?,
                    request_id,
                }
            }
            "DocumentUndo" => {
                let options = args
                    .first()
                    .map(Value::to_host_json)
                    .ok_or_else(|| anyhow::anyhow!("DocumentUndo requires options"))?;
                PluginRequest::DocumentUndo {
                    owner: plugin.to_string(),
                    path: options
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    transaction_id: options
                        .get("transaction_id")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| anyhow::anyhow!("DocumentUndo requires transaction_id"))?
                        .to_string(),
                    request_id,
                }
            }
            other => anyhow::bail!("unsupported Red host request: {other}"),
        };
        if let PluginRequest::CompanionCall { owner, .. } = &request {
            self.companion_owners.insert(owner.clone());
        }
        self.send_request(request);
        Ok(())
    }

    fn query(&mut self, _plugin: &str, query: &str) -> anyhow::Result<Value> {
        self.snapshots
            .get(query)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("host snapshot `{query}` is unavailable"))
    }

    fn dispatch(
        &mut self,
        profile: SemanticProfile,
        functions: &mut FunctionRetainer<'_>,
        path: &str,
        args: &[Value],
    ) -> anyhow::Result<Value> {
        let plugin = functions.program();
        match path {
            "red::add_command" => {
                let command = red_required_string(args, 0, path)?;
                let callback = red_required_callback(functions, args, 1, path)?;
                let metadata = args
                    .get(2)
                    .map(Value::to_json)
                    .map(serde_json::from_value::<CommandMetadata>)
                    .transpose()
                    .map_err(|error| {
                        anyhow::anyhow!("invalid metadata for command `{command}`: {error}")
                    })?
                    .unwrap_or_default();
                validate_command_registration(self, &callback, &metadata)?;
                if let Some(existing) = self.policy().commands.get(command) {
                    if existing.callback.plugin() != plugin {
                        anyhow::bail!(
                            "command `{command}` is already registered by plugin `{}`",
                            existing.callback.plugin()
                        );
                    }
                }
                self.policy_mut().commands.insert(
                    command.to_string(),
                    RedCommand {
                        callback: callback.into(),
                        metadata,
                    },
                );
                Ok(Value::Unit)
            }
            "red::on" => {
                let event = red_required_string(args, 0, path)?;
                let callback = red_required_callback(functions, args, 1, path)?;
                let listeners = self
                    .policy_mut()
                    .event_listeners
                    .entry(event.to_string())
                    .or_default();
                Arc::make_mut(listeners).push(callback.into());
                Ok(Value::Unit)
            }
            "red::execute" => {
                let action = red_required_string(args, 0, path)?;
                self.execute_with_handlers(
                    plugin,
                    action,
                    &args[1..],
                    Some(DialogHandlers::Husk(functions)),
                )
            }
            "red::request" => {
                let action = red_required_string(args, 0, path)?;
                let callback = red_required_callback(functions, args, 1, path)?;
                let request_id = self.start_request(plugin, action, &args[2..], callback.into())?;
                Ok(Value::Int(request_id.get()))
            }
            "red::state_bool" => {
                let key = red_required_string(args, 0, path)?;
                Ok(Value::Bool(
                    self.policy()
                        .plugin_states
                        .get(plugin)
                        .and_then(|state| state.get(key))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                ))
            }
            "red::state_set" => {
                if args.len() == 1 {
                    let value = args.first().cloned().unwrap_or(Value::Unit);
                    let Value::Struct { type_name, .. } = &value else {
                        anyhow::bail!("`red::state_set(state)` requires a state record");
                    };
                    let Some(expected_type) = self.policy().state_record_types.get(plugin) else {
                        anyhow::bail!(
                            "`red::state_set(state)` requires a `#[red::state]` initializer"
                        );
                    };
                    anyhow::ensure!(
                        type_name == expected_type,
                        "state type `{type_name}` does not match plugin state `{expected_type}`"
                    );
                    self.policy_mut()
                        .typed_states
                        .insert(plugin.to_string(), functions.retain_value(value)?);
                } else {
                    let key = red_required_string(args, 0, path)?.to_string();
                    let value = args.get(1).cloned().unwrap_or(Value::Unit);
                    self.policy_mut()
                        .plugin_states
                        .entry(plugin.to_string())
                        .or_default()
                        .insert(key, functions.retain_value(value)?);
                }
                Ok(Value::Unit)
            }
            "red::state_patch" => {
                let Some(Value::Struct {
                    type_name: patch_type,
                    fields: patch,
                }) = args.first()
                else {
                    anyhow::bail!("`red::state_patch(patch)` requires a typed state record");
                };
                let state=self.policy_mut().typed_states.get_mut(plugin).ok_or_else(||anyhow::anyhow!("`red::state_patch(patch)` requires an initialized `#[red::state]` record"))?;
                let Value::Struct {
                    type_name: state_type,
                    fields,
                } = &**state
                else {
                    anyhow::bail!(
                        "`red::state_patch(patch)` requires an initialized `#[red::state]` record"
                    );
                };
                anyhow::ensure!(
                    patch_type == state_type,
                    "state patch type `{patch_type}` does not match plugin state `{state_type}`"
                );
                for name in patch.keys() {
                    anyhow::ensure!(
                        fields.contains_key(name),
                        "state `{state_type}` has no field named `{name}`"
                    );
                }
                functions.patch_record(state, patch)?;
                Ok(Value::Unit)
            }
            "red::state" => {
                if args.is_empty() {
                    self.policy()
                        .typed_states
                        .get(plugin)
                        .map(|v| (**v).clone())
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "`red::state()` requires an initialized `#[red::state]` record"
                            )
                        })
                } else {
                    let key = red_required_string(args, 0, path)?;
                    Ok(self
                        .policy()
                        .plugin_states
                        .get(plugin)
                        .and_then(|state| state.get(key))
                        .map(|v| (**v).clone())
                        .unwrap_or(Value::Unit))
                }
            }
            "red::int" => {
                let fallback = args.get(1).and_then(Value::coerce_i64).unwrap_or(0);
                let n = args.first().and_then(Value::coerce_i64).unwrap_or(fallback);
                if profile == SemanticProfile::Native {
                    i32::try_from(n)
                        .map_err(|_| anyhow::anyhow!("red::int value out of i32 range: {n}"))?;
                }
                Ok(Value::Int(n))
            }
            "red::split" => {
                let value = red_required_string(args, 0, path)?;
                let delimiter = red_required_string(args, 1, path)?;
                if profile == SemanticProfile::Native {
                    return Ok(Value::Array(Arc::new(
                        value
                            .split(delimiter)
                            .map(|p| Value::String(p.to_owned()))
                            .collect(),
                    )));
                }
                Ok(Value::Json(serde_json::Value::Array(
                    value
                        .split(delimiter)
                        .map(|part| serde_json::Value::String(part.to_string()))
                        .collect(),
                )))
            }
            "red::parse_json" => {
                let value = red_required_string(args, 0, path)?;
                Ok(serde_json::from_str(value)
                    .map(|json| match profile {
                        SemanticProfile::Native => Value::from_json(json),
                        SemanticProfile::LegacyJavaScript => Value::Json(json),
                    })
                    .unwrap_or(Value::Unit))
            }
            _ => self.call_helper(plugin, path, args),
        }
    }

    fn call_helper(&mut self, plugin: &str, path: &str, args: &[Value]) -> anyhow::Result<Value> {
        match path {
            "red::viewport_layout" => self.query(plugin, "viewport_layout"),
            "red::windows" => self.query(plugin, "windows"),
            "red::editor_info" => self.query(plugin, "editor_info"),
            "red::log" => {
                self.log(&husk::join_values(args, " "));
                Ok(Value::Unit)
            }
            "red::push" => {
                let mut values = red_required_value_array(args, 0, path)?;
                Arc::make_mut(&mut values).push(args.get(1).cloned().unwrap_or(Value::Null));
                Ok(Value::Array(values))
            }
            "red::extend" => {
                let mut values = red_required_value_array(args, 0, path)?;
                let additional = red_required_value_array(args, 1, path)?;
                Arc::make_mut(&mut values).extend(additional.iter().cloned());
                Ok(Value::Array(values))
            }
            "red::unshift" => {
                let mut values = red_required_value_array(args, 0, path)?;
                Arc::make_mut(&mut values).insert(0, args.get(1).cloned().unwrap_or(Value::Null));
                Ok(Value::Array(values))
            }
            "red::contains" => {
                let values = red_required_value_array(args, 0, path)?;
                let needle = args.get(1).cloned().unwrap_or(Value::Null);
                Ok(Value::Bool(values.contains(&needle)))
            }
            "red::remove" => {
                let values = red_required_value_array(args, 0, path)?;
                let needle = args.get(1).cloned().unwrap_or(Value::Null);
                Ok(Value::Array(Arc::new(
                    values
                        .iter()
                        .filter(|value| **value != needle)
                        .cloned()
                        .collect(),
                )))
            }
            "red::reverse" => {
                let values = red_required_value_array(args, 0, path)?;
                Ok(Value::Array(Arc::new(
                    values.iter().rev().cloned().collect(),
                )))
            }
            "red::join" => {
                let values = red_required_value_array(args, 0, path)?;
                let separator = args.get(1).and_then(Value::as_str).unwrap_or("");
                Ok(Value::String(husk::join_values(&values, separator)))
            }
            "red::range" => {
                let end = args.first().and_then(Value::coerce_i64).unwrap_or(0).max(0);
                Ok(Value::Array(Arc::new((0..end).map(Value::Int).collect())))
            }
            "red::len" => {
                let length = match args.first() {
                    Some(Value::String(value)) => value.chars().count(),
                    Some(Value::Array(values)) => values.len(),
                    Some(Value::Object(values)) => values.len(),
                    Some(Value::Json(serde_json::Value::Array(values))) => values.len(),
                    Some(Value::Json(serde_json::Value::Object(values))) => values.len(),
                    Some(Value::Unit | Value::Null | Value::Missing(_)) | None => 0,
                    Some(value) => {
                        anyhow::bail!("`{path}` argument 0 has no length: {value:?}")
                    }
                };
                Ok(Value::Int(i64::try_from(length).unwrap_or(i64::MAX)))
            }
            "red::bool" => {
                let fallback = args.get(1).and_then(Value::as_bool).unwrap_or(false);
                Ok(Value::Bool(
                    args.first().and_then(red_value_to_bool).unwrap_or(fallback),
                ))
            }
            "red::string" => {
                let fallback = args.get(1).map(Value::to_log_string).unwrap_or_default();
                Ok(Value::String(
                    args.first()
                        .and_then(red_value_to_plain_string)
                        .unwrap_or(fallback),
                ))
            }
            "red::text_field" => {
                let text = args
                    .first()
                    .and_then(red_text_field_value)
                    .unwrap_or_default();
                Ok(Value::String(text))
            }
            "red::utf8_byte_to_char_index" => {
                let text = red_required_string(args, 0, path)?;
                let offset = args.get(1).and_then(Value::coerce_i64).unwrap_or(0);
                let offset = usize::try_from(offset).unwrap_or(0);
                let index = text
                    .char_indices()
                    .take_while(|(byte_index, _)| *byte_index < offset)
                    .count();
                Ok(Value::Int(i64::try_from(index).unwrap_or(i64::MAX)))
            }
            "red::blend_color" => {
                let foreground = args.first().and_then(red_color_channels);
                let background = args.get(1).and_then(red_color_channels);
                let opacity = args.get(2).and_then(Value::to_f64_lossy).unwrap_or(0.42);
                let Some((fr, fg, fb)) = foreground else {
                    return Ok(args.first().cloned().unwrap_or(Value::Unit));
                };
                let Some((br, bg, bb)) = background else {
                    return Ok(args.first().cloned().unwrap_or(Value::Unit));
                };
                let opacity = opacity.clamp(0.0, 1.0);
                let blend = |foreground: u8, background: u8| {
                    (f64::from(background)
                        + (f64::from(foreground) - f64::from(background)) * opacity)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                Ok(Value::Json(serde_json::json!({
                    "Rgb": {
                        "r": blend(fr, br),
                        "g": blend(fg, bg),
                        "b": blend(fb, bb),
                    }
                })))
            }
            "red::is_light_color" => {
                let Some((red, green, blue)) = args.first().and_then(red_color_channels) else {
                    return Ok(Value::Bool(false));
                };
                Ok(Value::Bool(
                    crate::color::Color::Rgb {
                        r: red,
                        g: green,
                        b: blue,
                    }
                    .is_light(),
                ))
            }
            "red::char_at" => {
                let value = red_required_string(args, 0, path)?;
                let index = args.get(1).and_then(Value::coerce_i64).unwrap_or(0);
                Ok(Value::String(husk::char_at(value, index)))
            }
            "red::trim" => {
                let value = red_required_string(args, 0, path)?;
                Ok(Value::String(value.trim().to_string()))
            }
            "red::lower" => {
                let value = red_required_string(args, 0, path)?;
                Ok(Value::String(value.to_lowercase()))
            }
            "red::starts_with" => {
                let value = red_required_string(args, 0, path)?;
                let prefix = red_required_string(args, 1, path)?;
                Ok(Value::Bool(value.starts_with(prefix)))
            }
            "red::ends_with" => {
                let value = red_required_string(args, 0, path)?;
                let suffix = red_required_string(args, 1, path)?;
                Ok(Value::Bool(value.ends_with(suffix)))
            }
            "red::replace_all" => {
                let value = red_required_string(args, 0, path)?;
                let from = red_required_string(args, 1, path)?;
                let to = red_required_string(args, 2, path)?;
                Ok(Value::String(value.replace(from, to)))
            }
            "red::trim_line_end" => {
                let value = red_required_string(args, 0, path)?;
                Ok(Value::String(
                    value
                        .strip_suffix("\r\n")
                        .or_else(|| value.strip_suffix('\n'))
                        .unwrap_or(value)
                        .to_string(),
                ))
            }
            "red::slice" => {
                let value = red_required_string(args, 0, path)?;
                let start = args.get(1).and_then(Value::coerce_i64);
                let end = args.get(2).and_then(Value::coerce_i64);
                Ok(Value::String(husk::slice_string(value, start, end, false)))
            }
            "red::is_whitespace" => {
                let value = red_required_string(args, 0, path)?;
                Ok(Value::Bool(value.chars().all(char::is_whitespace)))
            }
            "red::char" => {
                let codepoint = args.first().and_then(Value::coerce_i64).unwrap_or(0);
                let value = u32::try_from(codepoint)
                    .ok()
                    .and_then(char::from_u32)
                    .map_or_else(String::new, |character| character.to_string());
                Ok(Value::String(value))
            }
            "red::null" => Ok(Value::Null),
            "red::git_core" => {
                let operation = red_required_string(args, 0, path)?;
                let value = self.call_git_core(operation, &args[1..])?;
                let record = match operation {
                    "parse_status" => Some("GitState"),
                    "parse_commit_files" => Some("GitCommitFiles"),
                    "detail_document" => Some("GitWorkspaceDocument"),
                    _ => None,
                };
                if let Some((schema, record)) =
                    self.policy().payload_schemas.get(plugin).zip(record)
                {
                    return schema.named_record(record, &value.to_host_json());
                }
                Ok(value)
            }
            "red::document_symbol_chain" => {
                let symbols = red_required_value_array(args, 0, path)?;
                let cursor = args
                    .get(1)
                    .ok_or_else(|| anyhow::anyhow!("`{path}` requires a position"))?;
                let file = red_required_string(args, 2, path)?;
                Ok(Value::Array(Arc::new(super::document_symbols::chain(
                    &symbols, cursor, file,
                ))))
            }
            "red::neotree_core" => {
                let operation = red_required_string(args, 0, path)?;
                self.call_neotree_core(operation, &args[1..])
            }
            _ => anyhow::bail!("unknown Red host function `{path}`"),
        }
    }

    fn call_git_core(&mut self, operation: &str, args: &[Value]) -> anyhow::Result<Value> {
        // The full patch remains in plugin state for staging and the scratch view.
        // Only the bounded preview enters the instruction-metered document parser.
        let preview = if operation == "detail_document" {
            Some(git_detail_preview(args)?)
        } else {
            None
        };
        let args = preview.as_ref().map_or(args, |(args, _)| args.as_slice());
        let function = match operation {
            "parse_status" => "status::parse_status",
            "parse_commit_files" => "status::parse_commit_files",
            "display_entries" => "status::display_entries",
            "sign_hunks" => "patch::sign_hunks",
            "detail_document" => "patch::detail_document",
            "dashboard_hunk" => "patch::dashboard_hunk",
            "dashboard_range" => "patch::dashboard_range",
            "hunk_starts" => "patch::hunk_starts",
            "editor_hunk" => "patch::editor_hunk",
            "editor_range" => "patch::editor_range",
            "normalize_unsaved" => "patch::normalize_unsaved",
            "apply_hunk_args" => "commands::apply_hunk_args",
            "status_args" => "commands::status_args",
            "sign_diff_args" => "commands::sign_diff_args",
            "detail_diff_args" => "commands::detail_diff_args",
            "hunk_diff_args" => "commands::hunk_diff_args",
            "commit_args" => "commands::commit_args",
            "commit_history_args" => "commands::commit_history_args",
            _ => anyhow::bail!("unknown Git core operation `{operation}`"),
        };

        let result = lua::legacy_helper(&mut self.git_core, "git", function, args)?;
        if let Some((_, summary)) = preview {
            let mut document = result.to_json();
            document["added"] = summary.added.into();
            document["removed"] = summary.removed.into();
            document["total_lines"] = summary.total_lines.into();
            document["truncated"] = (summary.total_lines > summary.preview_lines).into();
            return Ok(Value::Json(document));
        }
        Ok(result)
    }

    fn call_neotree_core(&mut self, operation: &str, args: &[Value]) -> anyhow::Result<Value> {
        if operation == "status_entries" {
            return neotree_status_entries(args.first());
        }
        if matches!(operation, "build_rows" | "build_search_rows") {
            let model = TreePanelModel::from_husk_values(args)?;
            let rows = (0..model.len())
                .filter_map(|index| model.row(index))
                .collect::<Vec<_>>();
            return Ok(Value::from_json(serde_json::to_value(rows)?));
        }
        if operation == "update_panel" {
            const EAGER_TREE_ROWS: usize = 192;
            let id = args
                .first()
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("Neo-tree panel update requires an id"))?
                .to_string();
            let model = TreePanelModel::from_husk_values(&args[1..])?;
            crate::perf::gauge_max("neotree:total_rows", model.len() as u64);
            if model.len() <= EAGER_TREE_ROWS {
                let rows = (0..model.len())
                    .filter_map(|index| model.row(index))
                    .collect::<Vec<_>>();
                self.send_request(PluginRequest::UpdatePanel { id, rows });
            } else {
                self.send_request(PluginRequest::UpdateTreePanel { id, model });
            }
            return Ok(Value::Unit);
        }

        let function = match operation {
            "normalize_path" => "path::normalize",
            "path_name" => "path::name",
            "path_parent" => "path::parent",
            "path_join" => "path::join",
            "workspace_path" => "path::workspace",
            "name_extension" => "path::extension",
            "basename" => "path::basename",
            "tree_path" => "path::tree_path",
            "reveal_parts" => "path::reveal_parts",
            _ => anyhow::bail!("unknown Neo-tree core operation `{operation}`"),
        };

        lua::legacy_helper(&mut self.neotree_core, "neotree", function, args)
    }
}

#[derive(Default)]
struct GitDiffSummary {
    added: usize,
    removed: usize,
    total_lines: usize,
    preview_lines: usize,
}

fn git_detail_preview(args: &[Value]) -> anyhow::Result<(Vec<Value>, GitDiffSummary)> {
    const PREVIEW_LINES: usize = 1000;
    let text = red_required_string(args, 0, "Git detail document")?;
    let mut summary = GitDiffSummary::default();
    let mut preview = String::new();
    let mut in_hunk = false;
    for line in text.lines() {
        if summary.preview_lines < PREVIEW_LINES {
            if summary.preview_lines > 0 {
                preview.push('\n');
            }
            preview.push_str(line);
            summary.preview_lines += 1;
        }
        summary.total_lines += 1;
        if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if line.starts_with("@@ ") {
            in_hunk = true;
        } else if in_hunk {
            summary.added += usize::from(line.starts_with('+'));
            summary.removed += usize::from(line.starts_with('-'));
        }
    }
    let mut args = args.to_vec();
    args[0] = Value::String(preview);
    Ok((args, summary))
}

fn neotree_status_entries(value: Option<&Value>) -> anyhow::Result<Value> {
    let mut statuses = match value {
        Some(Value::Object(entries)) => entries
            .iter()
            .filter_map(|(path, status)| status.as_str().map(|status| (path.clone(), status)))
            .collect::<Vec<_>>(),
        Some(Value::Json(serde_json::Value::Object(entries))) => entries
            .iter()
            .filter_map(|(path, status)| status.as_str().map(|status| (path.clone(), status)))
            .collect::<Vec<_>>(),
        Some(Value::Unit | Value::Null | Value::Missing(_)) | None => Vec::new(),
        Some(_) => anyhow::bail!("Neo-tree status index must be an object"),
    };
    statuses.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    Ok(Value::Array(Arc::new(
        statuses
            .into_iter()
            .map(|(path, status)| Value::Struct {
                type_name: "PathStatus".to_string(),
                fields: Arc::new(BTreeMap::from([
                    ("path".to_string(), Value::String(path)),
                    ("status".to_string(), Value::String(status.to_string())),
                ])),
            })
            .collect(),
    )))
}

impl RedHost {
    fn register_annotated_function(
        &mut self,
        plugin: &str,
        function: &AnnotatedFunction,
    ) -> anyhow::Result<()> {
        let annotations = super::api::red_function_annotations(
            function.attributes(),
            function.parameter_count(),
            function.return_type(),
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "invalid Red plugin annotation at bytes {}..{}: {}",
                error.span.range.start,
                error.span.range.end,
                error.message
            )
        })?;
        for annotation in annotations {
            match annotation {
                super::api::RedFunctionAnnotation::Command {
                    name,
                    title,
                    category,
                    description,
                    aliases,
                    visible,
                    scope,
                    arguments,
                    completions,
                } => {
                    if let Some(existing) = self.policy().commands.get(&name) {
                        if existing.callback.plugin() == plugin {
                            anyhow::bail!("duplicate command annotation `{name}`");
                        }
                        anyhow::bail!(
                            "command `{name}` is already registered by plugin `{}`",
                            existing.callback.plugin()
                        );
                    }
                    let metadata = CommandMetadata {
                        title,
                        category,
                        description,
                        aliases,
                        visible,
                        scope,
                        arguments,
                        completions,
                    };
                    validate_command_registration(self, &function.function_ref(), &metadata)?;
                    self.policy_mut().commands.insert(
                        name,
                        RedCommand {
                            callback: function.function_ref().into(),
                            metadata,
                        },
                    );
                }
                super::api::RedFunctionAnnotation::Event { name } => {
                    let listeners = self.policy_mut().event_listeners.entry(name).or_default();
                    Arc::make_mut(listeners).push(function.function_ref().into());
                }
                super::api::RedFunctionAnnotation::StateInitializer => {
                    let Some(husk_ast::TypeExpr {
                        kind: husk_ast::TypeExprKind::Named(name),
                        ..
                    }) = function.return_type()
                    else {
                        anyhow::bail!("state initializer has no named state record type");
                    };
                    if self
                        .policy_mut()
                        .state_initializers
                        .insert(plugin.to_string(), function.function_ref())
                        .is_some()
                    {
                        anyhow::bail!("duplicate `#[red::state]` initializer for `{plugin}`");
                    }
                    self.policy_mut()
                        .state_record_types
                        .insert(plugin.to_string(), name.name.clone());
                }
                super::api::RedFunctionAnnotation::Config { key } => {
                    if !self
                        .policy_mut()
                        .config_bindings
                        .entry(plugin.to_string())
                        .or_default()
                        .insert(key.clone())
                    {
                        anyhow::bail!("duplicate `#[red::config]` binding for `{plugin}`");
                    }
                    let args = key.into_iter().map(Value::String).collect::<Vec<_>>();
                    self.start_request(plugin, "GetConfig", &args, function.function_ref().into())?;
                }
                super::api::RedFunctionAnnotation::Lifecycle { hook } => {
                    if self
                        .policy_mut()
                        .lifecycle_callbacks
                        .entry(plugin.to_string())
                        .or_default()
                        .insert(hook.clone(), function.function_ref())
                        .is_some()
                    {
                        anyhow::bail!("duplicate lifecycle annotation `{hook}` for `{plugin}`");
                    }
                }
            }
        }
        Ok(())
    }

    fn pre_activation_callbacks(&self, plugin: &str) -> Vec<FunctionRef> {
        self.policy()
            .state_initializers
            .get(plugin)
            .cloned()
            .into_iter()
            .collect()
    }

    fn complete_pre_activation_callback(
        &mut self,
        plugin: &str,
        callback: &FunctionRef,
        value: husk::RetainedValue,
    ) -> anyhow::Result<()> {
        if self.policy().state_initializers.get(plugin) != Some(callback) {
            anyhow::bail!("unknown state initializer for plugin `{plugin}`");
        }
        let Value::Struct { type_name, .. } = &*value else {
            anyhow::bail!("`#[red::state]` initializer must return a state record");
        };
        let expected_type = self
            .policy()
            .state_record_types
            .get(plugin)
            .ok_or_else(|| {
                anyhow::anyhow!("state initializer has no record type for `{plugin}`")
            })?;
        anyhow::ensure!(
            type_name == expected_type,
            "state initializer returned `{type_name}` instead of `{expected_type}`"
        );
        self.policy_mut()
            .typed_states
            .insert(plugin.to_string(), value);
        Ok(())
    }

    fn lifecycle_callback(&self, plugin: &str, hook: &str) -> Option<FunctionRef> {
        self.policy()
            .lifecycle_callbacks
            .get(plugin)
            .and_then(|callbacks| callbacks.get(hook))
            .cloned()
    }

    fn preserves_nominal_record(&self, plugin: &str, type_name: &str) -> bool {
        self.policy()
            .state_record_types
            .get(plugin)
            .is_some_and(|expected| expected == type_name)
    }
}

fn red_required_string<'a>(
    args: &'a [Value],
    index: usize,
    function: &str,
) -> anyhow::Result<&'a str> {
    args.get(index)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("`{function}` argument {index} must be a string"))
}

fn red_required_callback(
    functions: &mut FunctionRetainer<'_>,
    args: &[Value],
    index: usize,
    function: &str,
) -> anyhow::Result<FunctionRef> {
    match args.get(index) {
        Some(value @ (Value::Callback(_) | Value::Closure(_))) => functions.retain(value),
        _ => anyhow::bail!("`{function}` argument {index} must be a function callback"),
    }
}

fn red_handler_fields<'a, 'vm>(
    functions: &'a mut FunctionRetainer<'vm>,
    value: &'a Value,
    function: &'a str,
    nominal: &str,
) -> anyhow::Result<impl FnMut(&str) -> anyhow::Result<Option<Handler>> + 'a + use<'a, 'vm>> {
    let fields = match value {
        // A plugin may specialize the selected item in its handler record.
        // Validate each supplied callback and retain its own parameter annotations.
        Value::Struct { fields, .. } | Value::Object(fields) => fields,
        _ => anyhow::bail!("`{function}` handlers must be a {nominal} value"),
    };

    let callback = move |name: &str| -> anyhow::Result<Option<Handler>> {
        match fields.get(name) {
            None | Some(Value::Unit | Value::Null | Value::Missing(_)) => Ok(None),
            Some(value @ (Value::Callback(_) | Value::Closure(_))) => functions
                .retain(value)
                .map(|callback| Some(callback.into())),
            Some(_) => anyhow::bail!("`{function}` handler `{name}` must be a function callback"),
        }
    };

    Ok(callback)
}

fn red_picker_handlers(
    functions: &mut FunctionRetainer<'_>,
    value: &Value,
    function: &str,
) -> anyhow::Result<PickerHandlers> {
    let mut callback = red_handler_fields(functions, value, function, "PickerHandlers")?;
    let handlers = PickerHandlers {
        selected: callback("selected")?,
        cancelled: callback("cancelled")?,
        changed: callback("changed")?,
        query: callback("query")?,
        action: callback("action")?,
    };
    anyhow::ensure!(
        !handlers.is_empty(),
        "`{function}` requires at least one picker handler"
    );
    Ok(handlers)
}

fn red_composer_handlers(
    functions: &mut FunctionRetainer<'_>,
    value: &Value,
    function: &str,
) -> anyhow::Result<ComposerHandlers> {
    let mut callback = red_handler_fields(functions, value, function, "ComposerHandlers")?;
    let handlers = ComposerHandlers {
        submitted: callback("submitted")?,
        cancelled: callback("cancelled")?,
    };
    anyhow::ensure!(
        !handlers.is_empty(),
        "`{function}` requires at least one composer handler"
    );
    Ok(handlers)
}

fn red_required_value_array(
    args: &[Value],
    index: usize,
    function: &str,
) -> anyhow::Result<Arc<Vec<Value>>> {
    match args.get(index) {
        Some(Value::Array(values)) => Ok(values.clone()),
        Some(Value::Json(serde_json::Value::Array(values))) => Ok(Arc::new(
            values
                .iter()
                .cloned()
                .map(Value::from_json)
                .collect::<Vec<_>>(),
        )),
        _ => anyhow::bail!("`{function}` argument {index} must be an array"),
    }
}

fn red_value_to_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::Json(serde_json::Value::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn red_value_to_plain_string(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Json(serde_json::Value::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn red_text_field_value(value: &Value) -> Option<String> {
    let object = value.to_json();
    object
        .get("text")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            object
                .get("bytes")
                .and_then(serde_json::Value::as_str)
                .and_then(red_decode_base64)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        })
}

fn red_decode_base64(encoded: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut quartet = [0_u8; 4];
    let mut count = 0;
    for byte in encoded.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        quartet[count] = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        count += 1;
        if count == 4 {
            output.push((quartet[0] << 2) | (quartet[1] >> 4));
            output.push((quartet[1] << 4) | (quartet[2] >> 2));
            output.push((quartet[2] << 6) | quartet[3]);
            count = 0;
        }
    }
    match count {
        0 => Some(output),
        2 => {
            output.push((quartet[0] << 2) | (quartet[1] >> 4));
            Some(output)
        }
        3 => {
            output.push((quartet[0] << 2) | (quartet[1] >> 4));
            output.push((quartet[1] << 4) | (quartet[2] >> 2));
            Some(output)
        }
        _ => None,
    }
}

fn red_color_channels(value: &Value) -> Option<(u8, u8, u8)> {
    if let Value::String(value) = value {
        let hex = value.strip_prefix('#')?;
        if hex.len() < 6 {
            return None;
        }
        return Some((
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ));
    }
    let value = value.to_json();
    let channels = value.get("Rgb").or_else(|| value.get("Rgba"))?;
    Some((
        u8::try_from(channels.get("r")?.as_u64()?).ok()?,
        u8::try_from(channels.get("g")?.as_u64()?).ok()?,
        u8::try_from(channels.get("b")?.as_u64()?).ok()?,
    ))
}

fn first_json(args: &[Value]) -> anyhow::Result<serde_json::Value> {
    match args.first() {
        Some(value) => Ok(value.to_host_json()),
        _ => anyhow::bail!("host action expected a JSON event payload"),
    }
}

fn json_str<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
}

fn json_usize_at(value: &serde_json::Value, path: &[&str]) -> usize {
    let mut cursor = value;
    for key in path {
        let Some(next) = cursor.get(key) else {
            return 0;
        };
        cursor = next;
    }
    cursor.as_u64().map_or(0, |value| value as usize)
}

fn value_to_string(value: &Value) -> String {
    match value {
        Value::Unit | Value::Null | Value::Missing(_) => String::new(),
        Value::Range { .. } | Value::Struct { .. } | Value::Variant { .. } => {
            value.to_json().to_string()
        }
        Value::Callback(_) => "<callback>".to_string(),
        _ => value.to_log_string(),
    }
}

fn value_to_query_string(value: &Value) -> String {
    match value {
        Value::Json(value) => value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string),
        value => value_to_string(value),
    }
}

fn value_to_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Int(value) => u64::try_from(*value).ok(),
        Value::Float(value) if *value >= 0.0 => Some(*value as u64),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

fn value_to_i32(value: &Value) -> Option<i32> {
    match value {
        Value::Int(value) => i32::try_from(*value).ok(),
        Value::Float(value) if *value >= 0.0 && *value <= f64::from(i32::MAX) => {
            Some(*value as i32)
        }
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Mutex<RuntimeInner>>,
    dispatcher: Arc<Dispatcher<PluginRequest, PluginResponse>>,
}

/// A command currently registered by an active plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPluginCommand {
    /// Exact, case-sensitive command name.
    pub name: String,
    /// Plugin that owns the command.
    pub plugin: String,
    /// User-facing command information supplied during registration.
    pub metadata: CommandMetadata,
}

enum Instance {
    Husk(Box<HuskInstance<RedHost, ()>>),
    Lua(Box<lua::Plugin>),
}

impl Instance {
    fn available_heap_bytes(&mut self) -> usize {
        match self {
            Self::Husk(vm) => vm.available_heap_bytes(),
            Self::Lua(vm) => vm.available_heap_bytes(),
        }
    }

    fn before_exit(
        &mut self,
        name: &str,
        snapshot: serde_json::Value,
        host: &mut RedHost,
    ) -> anyhow::Result<()> {
        match self {
            Self::Husk(vm) => invoke_hook(
                &mut vm.calls(),
                host,
                name,
                "before_exit",
                vec![Value::Json(snapshot)],
            )
            .map(drop),
            Self::Lua(vm) => vm
                .lifecycle("before_exit", Some(Value::from_json(snapshot)), host)
                .map(drop),
        }
    }

    fn deactivate(&mut self, name: &str, host: &mut RedHost) -> anyhow::Result<()> {
        match self {
            Self::Husk(vm) => {
                invoke_hook(&mut vm.calls(), host, name, "deactivate", vec![]).map(drop)
            }
            Self::Lua(vm) => vm.dispose(host),
        }
    }
}

struct RuntimeInner {
    plugins: HashMap<String, Instance>,
    host: RedHost,
    anonymous_module_count: usize,
    typecheck_enabled: bool,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    pub fn new() -> Self {
        Self::try_new().expect("failed to initialize plugin runtime")
    }

    pub fn try_new() -> anyhow::Result<Self> {
        Self::try_new_with_permissions(HashMap::new())
    }

    pub fn new_with_permissions(process_permissions: HashMap<String, PluginPermissions>) -> Self {
        Self::try_new_with_permissions(process_permissions)
            .expect("failed to initialize plugin runtime")
    }

    pub fn try_new_with_permissions(
        process_permissions: HashMap<String, PluginPermissions>,
    ) -> anyhow::Result<Self> {
        let dispatcher = Arc::new(Dispatcher::new());
        ACTION_DISPATCHER.bind(dispatcher.clone());
        Ok(Self {
            inner: Arc::new(Mutex::new(RuntimeInner {
                plugins: HashMap::new(),
                host: RedHost::with_dispatcher(process_permissions, dispatcher.clone()),
                anonymous_module_count: 0,
                typecheck_enabled: true,
            })),
            dispatcher,
        })
    }

    pub(crate) fn send_request(&self, request: PluginRequest) {
        self.dispatcher.send_request(request);
    }

    pub(crate) fn try_recv_request(&self) -> Option<PluginRequest> {
        self.dispatcher.try_recv_request()
    }

    pub(crate) fn inherited_environment_keys(&self, plugin_name: &str) -> Vec<String> {
        self.inner
            .lock()
            .unwrap()
            .host
            .process_manager
            .inherited_environment_keys(plugin_name)
    }

    pub fn set_typecheck_enabled(&mut self, enabled: bool) {
        self.inner.lock().unwrap().typecheck_enabled = enabled;
    }

    pub(super) fn typecheck_enabled(&self) -> bool {
        self.inner.lock().unwrap().typecheck_enabled
    }

    pub async fn load_plugin(&mut self, name: &str, source: &str) -> anyhow::Result<()> {
        self.load_plugin_at(name, format!("plugins/{name}.hk"), source)
            .await
    }

    pub async fn load_plugin_at(
        &mut self,
        name: &str,
        path: impl Into<String>,
        source: &str,
    ) -> anyhow::Result<()> {
        self.load_source(
            name,
            &path.into(),
            source,
            SemanticProfile::default(),
            &mut Default::default(),
        )
    }

    pub(super) fn load_source(
        &mut self,
        name: &str,
        path: &str,
        source: &str,
        profile: SemanticProfile,
        inputs: &mut super::source::PluginInputs,
    ) -> anyhow::Result<()> {
        if lua::is_entry(path) {
            return self.load_lua_observing(name, path, source, inputs);
        }
        let path = super::source::plugin_display_path(path);
        let _span = crate::perf::PerfSpan::with_detail("husk:load", name);
        let mut inner = self.inner.lock().unwrap();
        let prepared = prepare_source(name, &path, source, inner.typecheck_enabled, profile)?;
        activate(&mut inner, name, prepared)
    }

    pub(super) fn load_precompiled_plugin(
        &mut self,
        name: &str,
        prepared: PreparedStartupPlugin,
    ) -> anyhow::Result<()> {
        let prepared = match prepared {
            PreparedStartupPlugin::Husk(p) => *p,
            PreparedStartupPlugin::Lua(p) => return self.activate_prepared_lua(name, *p),
        };
        let _span = crate::perf::PerfSpan::with_detail("husk:load", name);
        let mut inner = self.inner.lock().unwrap();
        activate(&mut inner, name, prepared)
    }

    /// Resolves and transactionally loads a multi-file Husk package.
    pub async fn load_plugin_package(
        &mut self,
        name: &str,
        manifest_path: &std::path::Path,
    ) -> anyhow::Result<()> {
        if lua::is_entry(manifest_path) {
            return self.load_lua_at(
                name,
                &manifest_path.to_string_lossy(),
                &lua::read_entry(manifest_path)?,
            );
        }
        let profile = super::registry::entry_profile(manifest_path)?;
        self.load_package(name, manifest_path, profile)
    }
    pub(super) fn load_package(
        &mut self,
        name: &str,
        manifest_path: &std::path::Path,
        profile: SemanticProfile,
    ) -> anyhow::Result<()> {
        let _span = crate::perf::PerfSpan::with_detail("husk:load_package", name);
        let package = ResolvedPackage::open(manifest_path, PackageLimits::default())?;
        let mut inner = self.inner.lock().unwrap();
        let prepared = prepare_package(name, &package, inner.typecheck_enabled, profile)?;
        activate(&mut inner, name, prepared)
    }

    pub fn unload_plugin(&mut self, name: &str) -> anyhow::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let result = plugins
            .remove(name)
            .map_or(Ok(()), |mut vm| vm.deactivate(name, host));
        host.remove_plugin(name);
        host.stop_processes(name);
        result
    }

    /// Returns the callback pickers and composers `plugin` opened that are still registered.
    #[must_use]
    pub fn plugin_dialogs(&self, plugin: &str) -> (Vec<PickerHandle>, Vec<ComposerHandle>) {
        let inner = self.inner.lock().unwrap();
        let policy = inner.host.policy();
        let pickers = policy
            .picker_handlers
            .iter()
            .filter(|(_, registration)| registration.plugin == plugin)
            .map(|(handle, _)| *handle)
            .collect();
        let composers = policy
            .composer_handlers
            .iter()
            .filter(|(_, registration)| registration.plugin == plugin)
            .map(|(handle, _)| *handle)
            .collect();
        (pickers, composers)
    }

    #[must_use]
    pub fn command_plugin(&self, command: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        resolve_command(&inner.host.policy().commands, command)
            .map(|(_, command, _)| command.callback.plugin().to_string())
    }

    /// Returns the key-dispatch scope declared by an active plugin command.
    #[must_use]
    pub fn command_scope(&self, command: &str) -> Option<CommandScope> {
        let inner = self.inner.lock().unwrap();
        resolve_command(&inner.host.policy().commands, command)
            .map(|(_, command, _)| command.metadata.scope)
    }

    /// Returns the active plugin commands in a stable order for discovery UI.
    #[must_use]
    pub fn registered_commands(&self) -> Vec<RegisteredPluginCommand> {
        let inner = self.inner.lock().unwrap();
        let mut commands = inner
            .host
            .policy()
            .commands
            .iter()
            .map(|(name, command)| RegisteredPluginCommand {
                name: name.clone(),
                plugin: command.callback.plugin().to_string(),
                metadata: command.metadata.clone(),
            })
            .collect::<Vec<_>>();
        commands.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        commands
    }

    pub async fn add_module(&mut self, code: &str) -> anyhow::Result<()> {
        let name = {
            let mut inner = self.inner.lock().unwrap();
            inner.anonymous_module_count += 1;
            format!("module-{}", inner.anonymous_module_count)
        };
        self.load_plugin(&name, code).await
    }

    pub async fn run(&mut self, code: &str) -> anyhow::Result<()> {
        self.add_module(code).await
    }

    pub async fn execute_command(&mut self, command: &str) -> anyhow::Result<()> {
        let _span = crate::perf::PerfSpan::with_detail("plugin:command", command);
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let (name, registered, raw_args) = resolve_command(&host.policy().commands, command)
            .ok_or_else(|| anyhow::anyhow!("unknown plugin command `{command}`"))?;
        let callback = registered.callback.clone();
        let named_args = if let Some(Instance::Lua(vm)) = plugins.get(callback.plugin()) {
            match vm.named_args(name, raw_args) {
                Ok(v) => v,
                Err(e) => {
                    host.send_request(PluginRequest::Action(Action::PrintWarning(e.to_string())));
                    return Ok(());
                }
            }
        } else {
            None
        };
        let args = if let Some(v) = named_args {
            vec![v]
        } else if registered.metadata.arguments {
            let payload = command_invocation_payload(name, raw_args);
            vec![decoded_callback_payload(host, &callback, 0, &payload)?]
        } else {
            Vec::new()
        };
        call_plugin_callback(plugins, host, &callback, args).map(drop)
    }

    pub async fn notify(&mut self, event: &str, args: serde_json::Value) -> anyhow::Result<()> {
        let _span = crate::perf::PerfSpan::with_detail("plugin:notify", event);
        let mut errors = self.deliver_event(None, event, args, true);
        match errors.pop() {
            Some((_, e)) => Err(e),
            None => Ok(()),
        }
    }

    pub fn notify_isolated(
        &mut self,
        event: &str,
        args: serde_json::Value,
    ) -> Vec<(String, anyhow::Error)> {
        self.deliver_event(None, event, args, false)
    }

    pub fn notify_plugin_isolated(
        &mut self,
        plugin: &str,
        event: &str,
        args: serde_json::Value,
    ) -> Vec<(String, anyhow::Error)> {
        self.deliver_event(Some(plugin), event, args, false)
    }

    fn deliver_event(
        &mut self,
        plugin: Option<&str>,
        event: &str,
        args: serde_json::Value,
        stop_on_error: bool,
    ) -> Vec<(String, anyhow::Error)> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let Some(callbacks) = lua::event_handlers(host, event, &args) else {
            return Vec::new();
        };
        let mut errors = Vec::new();
        for callback in callbacks
            .iter()
            .filter(|c| plugin.is_none_or(|p| c.plugin() == p))
        {
            let result = decoded_callback_payload(host, callback, 0, &args)
                .and_then(|arg| call_plugin_callback(plugins, host, callback, vec![arg]));
            if let Err(error) = result {
                errors.push((callback.plugin().to_string(), error));
                if stop_on_error {
                    break;
                }
            }
        }
        errors
    }

    #[must_use]
    pub fn picker_plugin(&self, handle: PickerHandle) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .host
            .policy()
            .picker_handlers
            .get(&handle)
            .map(|registration| registration.plugin.clone())
    }

    pub fn notify_picker(
        &mut self,
        handle: PickerHandle,
        event: PickerCallback,
    ) -> anyhow::Result<bool> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let kind = event.kind();
        let registration = if kind.is_terminal() {
            host.policy_mut().picker_handlers.remove(&handle)
        } else {
            host.policy().picker_handlers.get(&handle).cloned()
        };
        let Some(registration) = registration else {
            return Ok(false);
        };
        let Some(callback) = registration.handlers.callback(kind).cloned() else {
            return Ok(true);
        };
        call_plugin_callback(plugins, host, &callback, vec![picker_callback_value(event)])?;
        Ok(true)
    }

    pub fn release_picker(&mut self, handle: PickerHandle) -> bool {
        self.inner
            .lock()
            .unwrap()
            .host
            .policy_mut()
            .picker_handlers
            .remove(&handle)
            .is_some()
    }

    #[must_use]
    pub fn composer_plugin(&self, handle: ComposerHandle) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .host
            .policy()
            .composer_handlers
            .get(&handle)
            .map(|registration| registration.plugin.clone())
    }

    pub fn notify_composer(
        &mut self,
        handle: ComposerHandle,
        event: ComposerCallback,
    ) -> anyhow::Result<bool> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let registration = host.policy_mut().composer_handlers.remove(&handle);
        let Some(registration) = registration else {
            return Ok(false);
        };
        let Some(callback) = registration.handlers.callback(event.kind()).cloned() else {
            return Ok(true);
        };
        call_plugin_callback(
            plugins,
            host,
            &callback,
            vec![composer_callback_value(event)],
        )?;
        Ok(true)
    }

    pub fn release_composer(&mut self, handle: ComposerHandle) -> bool {
        self.inner
            .lock()
            .unwrap()
            .host
            .policy_mut()
            .composer_handlers
            .remove(&handle)
            .is_some()
    }

    pub async fn resolve_request(
        &mut self,
        request_id: RequestId,
        payload: serde_json::Value,
    ) -> anyhow::Result<bool> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let Some(PendingRequest { callback, request }) =
            host.policy_mut().pending_requests.remove(&request_id)
        else {
            return Ok(false);
        };
        let mut payload = decoded_callback_payload(host, &callback, 0, &payload)?;
        let request_id = Value::Int(request_id.get());
        if let Some(vm) = plugins.get_mut(callback.plugin()) {
            let available = vm.available_heap_bytes();
            let needed = heap_cell_size(&payload).saturating_add(heap_cell_size(&request_id));
            // A plugin needs heap to work through a list after it arrives, so a
            // list that only just fits still fails the callback. Trim lists past
            // half the free heap; other results can only be delivered or dropped.
            let list_field = trimmable_result_list(&request, &payload);
            let limit = if list_field.is_some() {
                available / 2
            } else {
                available
            };
            if needed > limit {
                let budget = (available / 2).saturating_sub(heap_cell_size(&request_id));
                match list_field.and_then(|field| trimmed_result(&payload, field, budget)) {
                    None if needed <= available => {}
                    Some((trimmed, kept)) => {
                        crate::log_warn!(
                            "Trimmed `{request}` result for plugin `{}` to {kept} entries: \
                             {needed} bytes exceeded its {available} free heap bytes",
                            callback.plugin()
                        );
                        payload = trimmed;
                    }
                    None => {
                        crate::log_warn!(
                            "Dropped `{request}` result for plugin `{}`: {needed} bytes \
                             exceeded its {available} free heap bytes",
                            callback.plugin()
                        );
                        host.send_request(PluginRequest::PluginResultDropped {
                            plugin: callback.plugin().to_string(),
                            request,
                            needed,
                            available,
                        });
                        if matches!(&callback,Handler::Lua(h) if h.is_task()) {
                            let failure = Value::from_json(
                                serde_json::json!({"ok":false,"code":"result_too_large","message":"host result exceeds the plugin memory limit"}),
                            );
                            call_plugin_callback(plugins, host, &callback, vec![failure])?;
                        }
                        return Ok(true);
                    }
                }
            }
        }
        call_plugin_callback(plugins, host, &callback, vec![payload, request_id])?;
        Ok(true)
    }

    #[must_use]
    pub fn request_plugin(&self, request_id: RequestId) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .host
            .policy()
            .pending_requests
            .get(&request_id)
            .map(|pending| pending.callback.plugin().to_string())
    }

    pub fn set_snapshot(&mut self, name: impl Into<String>, value: serde_json::Value) {
        let mut inner = self.inner.lock().unwrap();
        inner.host.set_snapshot(name, value);
    }

    /// Keep one immutable theme record. Themes with the same name can
    /// have different resolved colors, so compare the actual contents.
    pub(crate) fn set_editor_snapshot(
        &mut self,
        state: serde_json::Value,
        theme: &Theme,
    ) -> anyhow::Result<()> {
        let Value::Object(mut info) = Value::from_json(state) else {
            unreachable!("the editor supplies an object")
        };
        let mut inner = self.inner.lock().unwrap();
        let host = &mut inner.host;
        let value = match &host.editor_theme {
            Some((previous, value)) if previous.as_ref() == theme => value.clone(),
            _ => {
                let value = Value::from_json(serde_json::to_value(theme)?);
                host.editor_theme = Some((Box::new(theme.clone()), value.clone()));
                value
            }
        };
        Arc::make_mut(&mut info).insert("theme".into(), value);
        host.snapshots
            .insert("editor_info".into(), Value::Object(info));
        Ok(())
    }

    /// Reuse the immutable host records at unchanged screen rows. Keep just
    /// one viewport and build fresh metadata for every publication. Lua
    /// callbacks still receive their own mutable tables.
    pub(crate) fn set_viewport_snapshot(
        &mut self,
        metadata: serde_json::Value,
        rows: Vec<super::host::ViewportRow>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let host = &mut inner.host;
        let Value::Object(mut viewport) = Value::from_json(metadata) else {
            unreachable!("the editor supplies a viewport object")
        };
        host.viewport_rows = rows
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                let value = match host.viewport_rows.get(i) {
                    Some((previous, value)) if previous == &row => value.clone(),
                    _ => Value::from_json(serde_json::json!(&row)),
                };
                (row, value)
            })
            .collect();
        let records = host
            .viewport_rows
            .iter()
            .map(|(_, row)| row.clone())
            .collect();
        Arc::make_mut(&mut viewport).insert("rows".into(), Value::Array(Arc::new(records)));
        host.snapshots
            .insert("viewport_layout".into(), Value::Object(viewport));
    }

    /// Replaces only the cursor in an existing viewport snapshot.
    ///
    /// Shared row and metadata values remain untouched, and previously cloned
    /// snapshots continue to observe their original cursor.
    #[must_use]
    pub fn update_viewport_cursor(&mut self, cursor: serde_json::Value) -> bool {
        self.inner
            .lock()
            .unwrap()
            .host
            .update_viewport_cursor(cursor)
    }

    pub(crate) fn patch_focused_view(
        &mut self,
        window: &crate::window::Window,
        cursor: &super::host::PluginCursor,
        byte_column: usize,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner.host.patch_focus(window, cursor, byte_column)
            && inner
                .host
                .update_viewport_cursor(cursor.viewport(window.cy))
    }

    pub fn poll_process_events(&mut self) -> Vec<serde_json::Value> {
        let mut inner = self.inner.lock().unwrap();
        inner.host.poll_process_events()
    }

    pub fn poll_timer_callbacks(&mut self) -> Vec<PluginRequest> {
        self.inner.lock().unwrap().host.poll_timer_callbacks()
    }

    #[cfg(test)]
    fn pending_timeout_count(&self) -> usize {
        self.inner.lock().unwrap().host.pending_timeouts.len()
    }

    #[cfg(test)]
    fn schedule_test_timeout(&mut self, delay_ms: u64) -> String {
        self.inner.lock().unwrap().host.schedule_timeout(delay_ms)
    }

    #[cfg(test)]
    fn cancel_test_timeout(&mut self, timer_id: &str) {
        self.inner.lock().unwrap().host.cancel_timeout(timer_id);
    }

    pub async fn before_exit(&mut self, snapshot: serde_json::Value) -> anyhow::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let mut names = plugins.keys().cloned().collect::<Vec<_>>();
        names.sort_unstable();
        for name in names {
            if let Some(vm) = plugins.get_mut(&name) {
                vm.before_exit(&name, snapshot.clone(), host)?;
            }
        }
        Ok(())
    }

    pub async fn deactivate_all(&mut self) -> anyhow::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let mut names = plugins.keys().cloned().collect::<Vec<_>>();
        names.sort_unstable();
        let mut first_error = None;
        for name in names {
            let Some(mut vm) = plugins.remove(&name) else {
                continue;
            };
            if let Err(error) = vm.deactivate(&name, host) {
                first_error.get_or_insert(error);
            }
            host.stop_processes(&name);
        }
        host.clear_policy();
        first_error.map_or(Ok(()), Err)
    }
}

fn call_plugin_callback(
    plugins: &mut HashMap<String, Instance>,
    host: &mut RedHost,
    callback: &Handler,
    args: Vec<Value>,
) -> anyhow::Result<Value> {
    let vm = plugins.get_mut(callback.plugin()).ok_or_else(|| {
        anyhow::anyhow!(
            "Callback references unloaded plugin `{}`",
            callback.plugin()
        )
    })?;
    match (vm, callback) {
        (Instance::Husk(vm), Handler::Husk(callback)) => {
            let mut args = args;
            args.truncate(callback.parameters().len());
            vm.calls().invoke(host, callback, args)
        }
        (Instance::Lua(vm), Handler::Lua(callback)) => vm.invoke(callback, args, host),
        _ => anyhow::bail!("stale plugin handler"),
    }
}

/// Exact legacy command names win over argument-aware prefix resolution.
fn resolve_command<'a>(
    commands: &'a HashMap<String, RedCommand>,
    input: &'a str,
) -> Option<(&'a str, &'a RedCommand, &'a str)> {
    if let Some((name, command)) = commands.get_key_value(input) {
        return Some((name, command, ""));
    }
    let (name, raw_args) = crate::command::split_invocation(input);
    let (name, command) = commands.get_key_value(name)?;
    command
        .metadata
        .arguments
        .then_some((name, command, raw_args))
}

fn command_invocation_payload(name: &str, raw_args: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "args": raw_args.split_whitespace().collect::<Vec<_>>(),
        "raw_args": raw_args,
    })
}

fn validate_command_registration(
    host: &RedHost,
    callback: &FunctionRef,
    metadata: &CommandMetadata,
) -> anyhow::Result<()> {
    validate_command_arguments(metadata.arguments, &metadata.completions)?;
    if metadata.arguments {
        anyhow::ensure!(
            matches!(callback.parameters(), [None])
                || matches!(callback.parameters(), [Some(TypeExpr { kind: TypeExprKind::Named(name), .. })] if matches!(name.name.as_str(),"CommandInvocation" | "Json" | "JsValue")),
            "argument-aware command callback must take one CommandInvocation or Json parameter"
        );
        decoded_callback_payload(
            host,
            &Handler::Husk(callback.clone()),
            0,
            &command_invocation_payload("", ""),
        )?;
    }
    Ok(())
}

/// The list field a plugin can still use in part when the whole result is too large.
fn trimmable_result_list(request: &str, payload: &Value) -> Option<&'static str> {
    match request {
        "DocumentSymbols" | "WorkspaceSymbols" => Some("symbols"),
        "SearchWorkspaceContent" => Some("items"),
        "References" => Some("references"),
        // Only the workspace scope promises a newest-first prefix and a `total`;
        // an unscoped history is delivered whole or not at all, as before.
        "EditHistory" if result_field_is(payload, "scope", "workspace") => Some("entries"),
        _ => None,
    }
}

fn result_field_is(payload: &Value, field: &str, expected: &str) -> bool {
    let (Value::Struct { fields, .. } | Value::Object(fields)) = payload else {
        return false;
    };
    matches!(fields.get(field), Some(Value::String(value)) if value.as_str() == expected)
}

/// Keeps the longest prefix of `payload.field` whose result fits in `budget` heap
/// bytes, returning the trimmed result and how many entries it kept.
fn trimmed_result(payload: &Value, field: &str, budget: usize) -> Option<(Value, usize)> {
    let fields = match payload {
        Value::Struct { fields, .. } | Value::Object(fields) => fields,
        _ => return None,
    };
    let Value::Array(items) = fields.get(field)? else {
        return None;
    };
    let item_sizes = items.iter().map(heap_value_size).collect::<Vec<_>>();
    let envelope = heap_cell_size(payload).saturating_sub(item_sizes.iter().sum());
    let mut used = envelope;
    let kept = item_sizes
        .iter()
        .take_while(|size| {
            used = used.saturating_add(**size);
            used <= budget
        })
        .count();
    if envelope > budget {
        return None;
    }
    let mut trimmed_fields = (**fields).clone();
    trimmed_fields.insert(
        field.to_string(),
        Value::Array(Arc::new(items[..kept].to_vec())),
    );
    let trimmed = match payload {
        Value::Struct { type_name, .. } => Value::Struct {
            type_name: type_name.clone(),
            fields: Arc::new(trimmed_fields),
        },
        _ => Value::Object(Arc::new(trimmed_fields)),
    };
    Some((trimmed, kept))
}

fn decoded_callback_payload(
    host: &RedHost,
    callback: &Handler,
    index: usize,
    payload: &serde_json::Value,
) -> anyhow::Result<Value> {
    let Handler::Husk(callback) = callback else {
        return Ok(Value::from_json(payload.clone()));
    };
    host.policy()
        .payload_schemas
        .get(callback.plugin())
        .map_or_else(
            || Ok(Value::from_json(payload.clone())),
            |schema| schema.callback_argument(callback, index, payload),
        )
}

fn picker_callback_value(event: PickerCallback) -> Value {
    match event {
        PickerCallback::Selected(item) | PickerCallback::Changed(item) => {
            typed_json_value("PickerItem", serde_json::to_value(item).unwrap_or_default())
        }
        PickerCallback::Cancelled => Value::Struct {
            type_name: "PickerCancelled".to_string(),
            fields: Arc::new(BTreeMap::new()),
        },
        PickerCallback::Query(query) => Value::String(query),
        PickerCallback::Action {
            action,
            item,
            query,
        } => {
            let mut fields = BTreeMap::new();
            fields.insert("action".to_string(), Value::String(action));
            fields.insert(
                "item".to_string(),
                item.map_or(Value::Null, |item| {
                    typed_json_value("PickerItem", serde_json::to_value(item).unwrap_or_default())
                }),
            );
            fields.insert("query".to_string(), Value::String(query));
            Value::Struct {
                type_name: "PickerActionEvent".to_string(),
                fields: Arc::new(fields),
            }
        }
    }
}

fn composer_callback_value(event: ComposerCallback) -> Value {
    match event {
        ComposerCallback::Submitted(prompt) => Value::String(prompt),
        ComposerCallback::Cancelled => Value::Struct {
            type_name: "ComposerCancelled".to_string(),
            fields: Arc::new(BTreeMap::new()),
        },
    }
}

fn typed_json_value(type_name: &str, value: serde_json::Value) -> Value {
    let fields = value.as_object().map_or_else(BTreeMap::new, |object| {
        object
            .iter()
            .map(|(name, value)| (name.clone(), Value::from_json(value.clone())))
            .collect()
    });
    Value::Struct {
        type_name: type_name.to_string(),
        fields: Arc::new(fields),
    }
}

fn red_host_ast(profile: SemanticProfile) -> &'static HuskFile {
    static LEGACY: OnceLock<HuskFile> = OnceLock::new();
    static NATIVE: OnceLock<HuskFile> = OnceLock::new();
    let cache = match profile {
        SemanticProfile::LegacyJavaScript => &LEGACY,
        SemanticProfile::Native => &NATIVE,
    };
    cache.get_or_init(|| {
        let parsed = husk_parser::parse_str(crate::assets::host_declarations(profile));
        assert!(
            parsed.errors.is_empty(),
            "Red host declarations must parse: {:?}",
            parsed.errors
        );
        parsed
            .file
            .expect("Red host declarations must produce an AST")
    })
}

fn red_host_payload_schema(profile: SemanticProfile) -> &'static PluginPayloadSchema {
    static LEGACY: OnceLock<PluginPayloadSchema> = OnceLock::new();
    static NATIVE: OnceLock<PluginPayloadSchema> = OnceLock::new();
    let schema = match profile {
        SemanticProfile::Native => &NATIVE,
        SemanticProfile::LegacyJavaScript => &LEGACY,
    };
    schema.get_or_init(|| PluginPayloadSchema::for_source(red_host_ast(profile), profile))
}

fn compile_options(profile: SemanticProfile, typecheck: bool) -> CompileOptions {
    let options = CompileOptions::default()
        .with_profile(profile)
        .with_typecheck(typecheck);
    if typecheck || profile == SemanticProfile::Native {
        options.with_declaration(red_host_ast(profile).clone())
    } else {
        options
    }
}

pub(super) fn prepare_startup(
    name: &str,
    path: &str,
    source: &str,
    typecheck: bool,
    profile: SemanticProfile,
) -> anyhow::Result<PreparedStartupPlugin> {
    if lua::is_entry(path) {
        Ok(PreparedStartupPlugin::Lua(Box::new(lua::Plugin::prepare(
            name, path, source,
        )?)))
    } else {
        let path = super::source::plugin_display_path(path);
        Ok(PreparedStartupPlugin::Husk(Box::new(prepare_source(
            name, &path, source, typecheck, profile,
        )?)))
    }
}

pub(super) fn prepare_source(
    name: &str,
    path: &str,
    source: &str,
    typecheck: bool,
    profile: SemanticProfile,
) -> anyhow::Result<PreparedPlugin> {
    let engine = plugin_engine(profile, typecheck)?;
    let program = engine.compile_source(name, path, source)?;
    let syntax = program
        .program()
        .syntax()
        .configured(profile.executable_flags(&Default::default()));
    if typecheck {
        super::api::validate_parsed_source(name, path, source, &syntax)?;
    }
    let payload_schema = PluginPayloadSchema::for_source(&syntax, profile);
    Ok(PreparedPlugin::new(engine, program, payload_schema))
}

fn prepare_package(
    name: &str,
    package: &ResolvedPackage,
    typecheck: bool,
    profile: SemanticProfile,
) -> anyhow::Result<PreparedPlugin> {
    let engine = plugin_engine(profile, typecheck)?;
    let program = engine.compile_package(package)?;
    let selected = package.select_sources(profile.executable_flags(&Default::default()));
    let mut payload_schema = PluginPayloadSchema {
        profile,
        ..Default::default()
    };
    for module in &package.modules {
        let Some(syntax) = selected.get(&module.module_path) else {
            continue;
        };
        if typecheck {
            super::api::validate_parsed_source(
                name,
                &module.display_path.to_string_lossy(),
                &module.source,
                syntax,
            )?;
        }
        payload_schema.add_module(syntax, &module.module_path);
    }
    Ok(PreparedPlugin::new(engine, program, payload_schema))
}

impl PreparedPlugin {
    fn new(
        engine: Engine<RedHost>,
        mut program: CompiledModule,
        payload_schema: PluginPayloadSchema,
    ) -> Self {
        program.discard_analysis();
        Self {
            engine,
            program,
            payload_schema,
        }
    }
}

#[cfg(test)]
fn validate_plugin_source(name: &str, path: &str, source: &str) -> anyhow::Result<()> {
    prepare_source(name, path, source, true, SemanticProfile::default()).map(drop)
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;
    use std::{
        path::{Path, PathBuf},
        process::Command,
        time::{Duration, Instant},
    };

    #[cfg(not(windows))]
    use std::fs;

    use super::*;
    use crate::{color::Color, plugin::host::PluginRequest};

    /// Time for Git to answer. Each wait ends as soon as it has, so only a test that hangs
    /// takes this long. Starting Git can take seconds on a busy machine.
    const GIT_WAIT: Duration = Duration::from_secs(60);

    pub(super) fn drain_requests() {
        while ACTION_DISPATCHER.try_recv_request().is_some() {}
    }

    /// Plays the editor core for bundled Agent pane tests. Pane intents and agent
    /// events go through the real [`crate::editor::agent_pane_host::AgentPaneHost`], and its effects come
    /// back as the requests and notifications the editor would produce.
    #[derive(Default)]
    struct AgentCore {
        pane: crate::editor::agent_pane_host::AgentPaneHost,
        turns: u32,
        /// Runtime the state belongs to; a test with a new runtime starts fresh.
        runtime: Option<std::sync::Weak<Mutex<RuntimeInner>>>,
    }

    fn agent_core_for(runtime: &Runtime) {
        // A weak handle survives moves but never matches a dropped runtime whose
        // memory a later test happens to reuse.
        AGENT_CORE.with(|core| {
            let same = core
                .borrow()
                .runtime
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
                .is_some_and(|inner| Arc::ptr_eq(&inner, &runtime.inner));
            if !same {
                // The editor publishes the idle snapshot at startup; only changes follow.
                let mut pane = crate::editor::agent_pane_host::AgentPaneHost::default();
                pane.mark_published(pane.snapshot());
                *core.borrow_mut() = AgentCore {
                    pane,
                    runtime: Some(Arc::downgrade(&runtime.inner)),
                    ..AgentCore::default()
                };
            }
        });
    }

    thread_local! {
        static AGENT_CORE: std::cell::RefCell<AgentCore> = std::cell::RefCell::new(AgentCore::default());
    }

    /// Takes every queued plugin request.
    fn drain_collect() -> Vec<PluginRequest> {
        std::iter::from_fn(|| ACTION_DISPATCHER.try_recv_request()).collect()
    }

    fn sent_agent_prompts(requests: &[PluginRequest]) -> Vec<(String, String)> {
        requests
            .iter()
            .filter_map(|request| match request {
                PluginRequest::AgentPrompt { session_id, text } => {
                    Some((session_id.clone(), text.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn printed_messages(requests: &[PluginRequest]) -> Vec<String> {
        requests
            .iter()
            .filter_map(|request| match request {
                PluginRequest::Action(
                    Action::Print(message) | Action::PublishIssue { message, .. },
                ) => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    fn panel_statuses(requests: &[PluginRequest]) -> Vec<Option<(String, bool)>> {
        requests
            .iter()
            .filter_map(|request| match request {
                PluginRequest::SetTextPanelStatus { id, status } if id == "agent-conversation" => {
                    Some(
                        status
                            .as_ref()
                            .map(|status| (status.label.clone(), status.busy)),
                    )
                }
                _ => None,
            })
            .collect()
    }

    /// Blocks of the last full Agent panel render.
    fn last_panel_blocks(requests: &[PluginRequest]) -> Vec<crate::plugin::TextPanelBlock> {
        requests
            .iter()
            .rev()
            .find_map(|request| match request {
                PluginRequest::UpdateTextPanel { id, blocks } if id == "agent-conversation" => {
                    Some(blocks.clone())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Lets the core observe an agent event, notifies the plugin, then settles.
    async fn core_notify(runtime: &mut Runtime, event: &str, payload: serde_json::Value) {
        agent_core_for(runtime);
        AGENT_CORE.with(|core| core.borrow_mut().pane.observe(event, &payload));
        runtime.notify(event, payload).await.unwrap();
        core_settle(runtime).await;
    }

    fn absorb_plugin_requests(passed: &mut Vec<PluginRequest>) {
        use crate::editor::agent_pane_host::PaneIntentResult;
        while let Some(mut request) = ACTION_DISPATCHER.try_recv_request() {
            let result = AGENT_CORE.with(|core| core.borrow_mut().pane.apply(&mut request));
            if result == PaneIntentResult::Unrelated {
                passed.push(request);
            }
        }
    }

    async fn core_settle(runtime: &mut Runtime) {
        agent_core_for(runtime);
        let mut passed = Vec::new();
        for _ in 0..64 {
            absorb_plugin_requests(&mut passed);
            let snapshot = AGENT_CORE.with(|core| core.borrow_mut().pane.pending_snapshot());
            let published = snapshot.is_some();
            if let Some(snapshot) = snapshot {
                runtime
                    .notify("agent:pane_state", serde_json::to_value(&snapshot).unwrap())
                    .await
                    .unwrap();
                AGENT_CORE.with(|core| core.borrow_mut().pane.mark_published(snapshot));
            }
            let mut requests = Vec::new();
            AGENT_CORE.with(|core| {
                core.borrow_mut().pane.drain(
                    || PathBuf::from("/workspace"),
                    |request| requests.push(request),
                )
            });
            if published {
                absorb_plugin_requests(&mut passed);
            }
            if !published && requests.is_empty() {
                break;
            }
            for request in requests {
                passed.push(request);
                if let Some(PluginRequest::AgentPrompt { session_id, .. }) = passed.last() {
                    // Simulate the backend acknowledging each dispatched turn.
                    let payload = AGENT_CORE.with(|core| {
                        let mut core = core.borrow_mut();
                        core.turns += 1;
                        let turn_id = format!("turn-{}", core.turns);
                        let payload =
                            serde_json::json!({"session_id":session_id, "turn_id":turn_id});
                        core.pane.observe("agent:turn_started", &payload);
                        payload
                    });
                    runtime.notify("agent:turn_started", payload).await.unwrap();
                    absorb_plugin_requests(&mut passed);
                }
            }
        }
        // Hand everything else back so tests assert on it as before.
        for request in passed {
            ACTION_DISPATCHER.send_request(request);
        }
    }

    #[test]
    fn monotonic_time_uses_a_shared_millisecond_clock() {
        let mut first_host = RedHost::new(HashMap::new());
        let mut second_host = RedHost::new(HashMap::new());
        let Value::Int(first) = first_host
            .test_call("red::execute", &[Value::String("MonotonicTime".into())])
            .unwrap()
        else {
            panic!("MonotonicTime must return an integer");
        };
        std::thread::sleep(Duration::from_millis(2));
        let Value::Int(second) = second_host
            .test_call("red::execute", &[Value::String("MonotonicTime".into())])
            .unwrap()
        else {
            panic!("MonotonicTime must return an integer");
        };
        assert!(first >= 0);
        assert!(second >= first + 2);
    }

    #[test]
    fn plugin_payload_schemas_reuse_shared_host_type_definitions() {
        let parsed = husk_parser::parse_str("pub fn activate() {}");
        let schema = PluginPayloadSchema::for_source(
            parsed.file.as_ref().unwrap(),
            SemanticProfile::default(),
        );

        assert!(!schema.definitions.contains_key("PickerItem"));
        assert!(matches!(
            schema.definition("PickerItem"),
            Some(PayloadTypeDefinition::Record(_))
        ));
    }

    #[tokio::test]
    async fn cloned_reload_policies_share_immutable_plugin_payload_schemas() {
        let mut runtime = Runtime::new();
        runtime
            .load_plugin("schema-sharing", "pub fn activate() {}")
            .await
            .unwrap();
        let inner = runtime.inner.lock().unwrap();
        let cloned = inner.host.policy.clone();

        assert!(Arc::ptr_eq(
            inner
                .host
                .policy
                .payload_schemas
                .get("schema-sharing")
                .unwrap(),
            cloned.payload_schemas.get("schema-sharing").unwrap(),
        ));
    }

    #[tokio::test]
    async fn first_plugin_activation_does_not_clone_an_unused_teardown_policy() {
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "existing",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Existing", run = function(ctx)  end }
"#,
            )
            .unwrap();
        let mut inner = runtime.inner.lock().unwrap();

        inner.host.begin_initial_activation();

        assert!(inner.host.staged_policy.is_some());
        assert!(inner.host.teardown_policy.is_none());
        assert!(inner.host.policy.commands.contains_key("Existing"));
        inner.host.rollback_reload();
        assert!(inner.host.policy.commands.contains_key("Existing"));
    }

    #[tokio::test]
    async fn scratch_buffer_requests_preserve_syntax_submit_and_cancel_commands() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "scratch_owner",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.buffers.scratch("[Prompt].txt", "draft", {
        syntax = "gitcommit", submit = "SubmitPrompt", cancel = "CancelPrompt",
    }, function() end)
end)
"#,
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenScratchBuffer {
                name,
                text,
                syntax,
                submit_command,
                cancel_command,
                ..
            } => {
                assert_eq!(name, "[Prompt].txt");
                assert_eq!(text, "draft");
                assert_eq!(syntax.as_deref(), Some("gitcommit"));
                assert_eq!(submit_command.as_deref(), Some("SubmitPrompt"));
                assert_eq!(cancel_command.as_deref(), Some("CancelPrompt"));
            }
            _ => panic!("expected a managed scratch-buffer request"),
        }
    }

    #[tokio::test]
    async fn readonly_split_requests_keep_preview_fields() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "preview_owner",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.buffers.readonly_split({
        key = "before:src/main.rs",
        name = "[Git before] src/main.rs@HEAD",
        text = "fn main() {}\n",
        line = 2,
        syntax = "src/main.rs",
        side = "before",
    }, function() end)
end)
"#,
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenReadonlySplit {
                key,
                name,
                text,
                line,
                syntax,
                side,
                ..
            } => {
                assert_eq!(key, "preview_owner:before:src/main.rs");
                assert_eq!(name, "[Git before] src/main.rs@HEAD");
                assert_eq!(text, "fn main() {}\n");
                assert_eq!(line, 2);
                assert_eq!(syntax.as_deref(), Some("src/main.rs"));
                assert_eq!(side.as_deref(), Some("before"));
            }
            _ => panic!("expected a read-only split request"),
        }
    }

    #[tokio::test]
    async fn plugins_can_replace_text_panel_composer_history() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "history_owner",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.ui.set_text_panel_composer_history("agent", { "newest", "older" })
end)
"#,
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetTextPanelComposerHistory { id, history } => {
                assert_eq!(id, "agent");
                assert_eq!(history, ["newest", "older"]);
            }
            _ => panic!("expected text-panel composer history update"),
        }
    }

    fn recv_agent_composer() -> (ComposerHandle, Option<String>, String, Vec<String>) {
        loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::OpenCallbackComposer {
                    owner,
                    handle,
                    title,
                    query,
                    history,
                } => {
                    assert_eq!(owner, "agent");
                    return (handle, title, query, history);
                }
                PluginRequest::SetTextPanelComposerHistory { id, .. } => {
                    assert_eq!(id, "agent-conversation");
                }
                _ => panic!("expected callback-scoped agent composer"),
            }
        }
    }

    /// Finds the agent picker with `expected_title` among collected requests.
    fn find_agent_picker(
        requests: &[PluginRequest],
        expected_title: &str,
    ) -> (PickerHandle, Vec<PickerItem>) {
        requests
            .iter()
            .find_map(|request| match request {
                PluginRequest::OpenCallbackPicker {
                    owner,
                    handle,
                    title,
                    items,
                    ..
                } if owner == "agent" && title.as_deref() == Some(expected_title) => {
                    Some((*handle, items.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected the {expected_title:?} agent picker"))
    }

    fn recv_agent_picker(expected_title: &str) -> (PickerHandle, Vec<PickerItem>) {
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                owner,
                handle,
                title,
                items,
                options,
            } => {
                assert_eq!(owner, "agent");
                assert_eq!(title.as_deref(), Some(expected_title));
                if expected_title == "Agent permission" {
                    assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
                    assert!(items.iter().all(|item| item.detail.is_none()));
                }
                (handle, items)
            }
            _ => panic!("expected callback-scoped agent picker"),
        }
    }

    fn expect_agent_model_header() -> RequestId {
        let catalog_request = expect_model_catalog_request();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetTextPanelHeaderDetail {
                id,
                detail: Some(detail),
            } => {
                assert_eq!(id, "agent-conversation");
                assert_eq!(detail.text, "Codex");
                assert!(detail.secondary.is_empty());
                assert_eq!(detail.action.as_deref(), Some("model"));
                assert_eq!(detail.shortcut.as_deref(), Some("Alt-m"));
            }
            _ => panic!("expected initial Agent model header"),
        }
        catalog_request
    }

    async fn resolve_prompt_history(runtime: &mut Runtime, history: serde_json::Value) {
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "agent");
                assert_eq!(key, "prompt_history");
                request_id
            }
            _ => panic!("expected prompt-history request"),
        };
        runtime
            .resolve_request(request_id, serde_json::json!({ "value": history }))
            .await
            .unwrap();
    }

    /// Settles a first prompt through the core and checks what the pane shows
    /// while Codex starts: the message once, a busy "Starting agent…" status,
    /// saved history, and exactly one new-session request.
    async fn recv_optimistic_agent_start(
        runtime: &mut Runtime,
        prompt: &str,
        expected_history: serde_json::Value,
        expect_panel_creation: bool,
    ) {
        core_settle(runtime).await;
        let mut created = false;
        let mut rendered = false;
        let mut busy = false;
        let mut history_saved = false;
        let mut started = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::CreateTextPanel { id, .. } => {
                    assert_eq!(id, "agent-conversation");
                    created = true;
                }
                PluginRequest::SetTextPanelComposerHistory { id, history } => {
                    assert_eq!(id, "agent-conversation");
                    assert_eq!(serde_json::json!(history), expected_history);
                }
                PluginRequest::SetTextPanelHeaderDetail {
                    detail: Some(detail),
                    ..
                } => {
                    assert_eq!(detail.text, "Codex");
                }
                PluginRequest::AgentModelRequest {
                    request:
                        crate::agent_backend::types::ModelQuery::ReadDefault { .. }
                        | crate::agent_backend::types::ModelQuery::List,
                    ..
                } => {}
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    assert_eq!(id, "agent-conversation");
                    let shown = blocks
                        .iter()
                        .filter(|block| {
                            block.kind == crate::plugin::TextPanelBlockKind::User
                                && block.text == prompt
                        })
                        .count();
                    assert!(shown <= 1, "an optimistic prompt must appear at most once");
                    rendered |= shown == 1;
                }
                PluginRequest::SetTextPanelStatus {
                    id,
                    status: Some(status),
                } => {
                    assert_eq!(id, "agent-conversation");
                    busy |= status.busy && status.label == "Starting agent…";
                }
                PluginRequest::SetPluginStorage { plugin, key, value } => {
                    assert_eq!(plugin, "agent");
                    assert_eq!(key, "prompt_history");
                    assert_eq!(value, expected_history);
                    history_saved = true;
                }
                PluginRequest::AgentNewSession { cwd } => {
                    assert_eq!(cwd, Path::new("/workspace"));
                    assert!(!started, "one prompt must start one session");
                    started = true;
                }
                PluginRequest::SetTextPanelStatus { status: None, .. }
                | PluginRequest::FocusTextPanelComposer { .. }
                | PluginRequest::SetPanelVisible { .. }
                | PluginRequest::Action(Action::Refresh) => {}
                other => panic!(
                    "unexpected request during optimistic agent startup: {}",
                    other.label()
                ),
            }
        }
        assert!(rendered, "the prompt must be visible while Codex starts");
        assert!(busy, "the pane must show that Codex is starting");
        assert!(history_saved, "prompt history must be saved");
        assert!(started, "the core must request a session");
        assert_eq!(created, expect_panel_creation);
    }

    async fn submit_agent_prompt(runtime: &mut Runtime, prompt: &str) {
        runtime.execute_command("AgentPrompt").await.unwrap();
        loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::SetTextPanelComposerState {
                    id,
                    enabled,
                    status,
                } => {
                    assert_eq!(id, "agent-conversation");
                    assert!(enabled);
                    assert!(status
                        .as_deref()
                        .is_some_and(|status| status.contains("Archived conversation")));
                }
                PluginRequest::FocusTextPanelComposer { id } => {
                    assert_eq!(id, "agent-conversation");
                    runtime
                        .notify(
                            "panel:event:agent-conversation",
                            serde_json::json!({ "action": "submit", "text": prompt }),
                        )
                        .await
                        .unwrap();
                    core_settle(runtime).await;
                    break;
                }
                PluginRequest::GetPluginStorage {
                    plugin,
                    key,
                    request_id,
                } => {
                    assert_eq!(plugin, "agent");
                    assert_eq!(key, "prompt_history");
                    runtime
                        .resolve_request(request_id, serde_json::json!({ "value": [] }))
                        .await
                        .unwrap();
                    let handle = recv_agent_composer().0;
                    assert!(runtime
                        .notify_composer(handle, ComposerCallback::Submitted(prompt.to_string()))
                        .unwrap());
                    break;
                }
                _ => panic!("expected docked or floating agent composer"),
            }
        }
        core_settle(runtime).await;
    }

    async fn open_agent_setup_picker(runtime: &mut Runtime) -> (PickerHandle, Vec<PickerItem>) {
        core_notify(
            runtime,
            "agent:error",
            serde_json::json!({ "message": "Codex login required" }),
        )
        .await;
        loop {
            if let PluginRequest::OpenCallbackPicker {
                owner,
                handle,
                title,
                items,
                ..
            } = ACTION_DISPATCHER.recv_request()
            {
                assert_eq!(owner, "agent");
                assert_eq!(title.as_deref(), Some("Retry Codex"));
                return (handle, items);
            }
        }
    }

    fn sample_indent_layout() -> serde_json::Value {
        serde_json::json!({
            "buffer_index": 3,
            "revision": 1,
            "vtop": 0,
            "width": 80,
            "height": 24,
            "cursor": { "x": 0, "y": 2 },
            "indentation": {
                "shift_width": 4,
                "tab_width": 4,
            },
            "rows": [
                { "line": 0, "text": "fn main() {", "first_segment": true },
                { "line": 1, "text": "    if ok {", "first_segment": true },
                { "line": 2, "text": "        call();", "first_segment": true },
                { "line": 3, "text": "    }", "first_segment": true },
                { "line": 4, "text": "}", "first_segment": true }
            ]
        })
    }

    fn non_tabstop_indent_layout() -> serde_json::Value {
        let mut layout = sample_indent_layout();
        layout["cursor"]["y"] = serde_json::json!(1);
        layout["rows"] = serde_json::json!([
            { "line": 0, "text": "fn main() {", "first_segment": true },
            {
                "line": 1,
                "text": format!("{}call();", " ".repeat(39)),
                "first_segment": true
            },
            { "line": 2, "text": "}", "first_segment": true }
        ]);
        layout
    }

    fn sample_indent_editor_info(normal: Color, active: Color) -> serde_json::Value {
        serde_json::json!({
            "theme": {
                "colors": {
                    "editorIndentGuide.background": normal,
                    "editorIndentGuide.activeBackground": active,
                    "editor.foreground": Color::Rgb { r: 220, g: 220, b: 220 },
                    "editor.background": Color::Rgb { r: 16, g: 16, b: 16 },
                },
                "style": {
                    "fg": Color::Rgb { r: 220, g: 220, b: 220 },
                    "bg": Color::Rgb { r: 16, g: 16, b: 16 },
                },
                "gutter_style": { "fg": null },
            }
        })
    }

    fn sample_symbol_payload() -> serde_json::Value {
        serde_json::json!({
            "ok": true,
            "total": 1,
            "symbols": [{
                "id": "root:0:main",
                "parent_id": null,
                "name": "main",
                "detail": "fn()",
                "kind": 12,
                "kind_name": "Function",
                "file": "src/main.rs",
                "range": {
                    "start": { "line": 4, "character": 0 },
                    "end": { "line": 6, "character": 1 }
                },
                "selection_range": {
                    "start": { "line": 4, "character": 3 },
                    "end": { "line": 4, "character": 7 }
                },
                "depth": 0
            }]
        })
    }

    fn sample_symbol_payload_with_count(count: usize) -> serde_json::Value {
        let symbols = (0..count)
            .map(|index| {
                serde_json::json!({
                    "id": format!("root:{index}:symbol_{index}"),
                    "parent_id": null,
                    "name": format!("symbol_{index}"),
                    "detail": "fn()",
                    "kind": 12,
                    "kind_name": "Function",
                    "file": "src/editor.rs",
                    "range": {
                        "start": { "line": index, "character": 0 },
                        "end": { "line": index, "character": 10 }
                    },
                    "selection_range": {
                        "start": { "line": index, "character": 3 },
                        "end": { "line": index, "character": 9 }
                    },
                    "depth": 0
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "ok": true,
            "total": count,
            "symbols": symbols,
        })
    }

    fn sample_reference_payload_with_count(count: usize) -> serde_json::Value {
        let references = (0..count)
            .map(|index| {
                serde_json::json!({
                    "file": format!("src/reference_{index}.rs"),
                    "range": {
                        "start": { "line": index, "character": 1 },
                        "end": { "line": index, "character": 4 }
                    }
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "ok": true,
            "file": "src/main.rs",
            "position": { "line": 0, "character": 0 },
            "total": count,
            "references": references,
        })
    }

    async fn request_document_symbols(runtime: &mut Runtime) -> (PickerHandle, RequestId) {
        runtime.execute_command("LspDocumentSymbols").await.unwrap();
        pending_document_symbols()
    }

    /// Reads the picker that opens before the server answers, and the request that follows it.
    fn pending_document_symbols() -> (PickerHandle, RequestId) {
        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                owner,
                handle,
                title,
                items,
                options,
            } => {
                assert_eq!(owner, "lsp_symbols");
                assert_eq!(title.as_deref(), Some("Document Symbols"));
                assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
                assert!(options.busy);
                assert!(items.is_empty());
                handle
            }
            _ => panic!("expected a document-symbol picker"),
        };
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::DocumentSymbols {
                request_id,
                buffer_index: None,
            } => (handle, request_id),
            _ => panic!("expected a document-symbol request"),
        }
    }

    fn received_document_symbols(handle: PickerHandle) -> Vec<crate::ui::PickerItem> {
        let items = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } if id == handle.get() => items,
            _ => panic!("expected document symbols"),
        };
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get()
        ));
        items
    }

    async fn load_lsp_symbols(runtime: &mut Runtime) {
        runtime.load_bundled_plugin("lsp_symbols").await.unwrap();
        let config_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("plugin_config"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(
                config_request_id,
                serde_json::json!({
                    "value": {
                        "lsp_symbols": {
                            "icons": {
                                "enabled": true,
                                "overrides": {}
                            }
                        }
                    }
                }),
            )
            .await
            .unwrap();
    }

    async fn notify_lsp_symbols_progress(runtime: &mut Runtime, kind: &str) {
        runtime
            .notify(
                "lsp:progress",
                serde_json::json!({
                    "token": "index",
                    "kind": kind,
                    "lsp_client": {
                        "name": "rust_analyzer",
                        "workspace_root": "/repo",
                    },
                }),
            )
            .await
            .unwrap();
    }

    pub(super) async fn pump_process_events(runtime: &mut Runtime) -> anyhow::Result<()> {
        for event in runtime.poll_process_events() {
            let Some(process_id) = event
                .get("process_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            runtime
                .notify(&format!("process:{process_id}"), event)
                .await?;
        }
        Ok(())
    }

    async fn load_project_search(runtime: &mut Runtime) {
        runtime.load_bundled_plugin("project_search").await.unwrap();
    }

    async fn open_project_search_picker(runtime: &mut Runtime) -> PickerHandle {
        open_project_search_picker_with_filters(runtime, serde_json::Value::Null, &[]).await
    }

    async fn open_project_search_picker_with_filters(
        runtime: &mut Runtime,
        saved_filters: serde_json::Value,
        expected_badges: &[&str],
    ) -> PickerHandle {
        runtime.execute_command("ProjectSearch").await.unwrap();

        let cwd_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("cwd"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(cwd_request_id, serde_json::json!({ "value": "." }))
            .await
            .unwrap();
        let storage_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "project_search");
                assert_eq!(key, "history_by_cwd");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(storage_request_id, serde_json::json!({ "value": {} }))
            .await
            .unwrap();
        let filter_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "project_search");
                assert_eq!(key, "filters");
                request_id
            }
            _ => panic!("expected a filter storage request"),
        };
        runtime
            .resolve_request(
                filter_request_id,
                serde_json::json!({ "value": saved_filters }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                owner,
                handle,
                title,
                items,
                options,
            } => {
                assert_eq!(owner, "project_search");
                assert_eq!(title.as_deref(), Some("Find in Files"));
                assert!(items.is_empty());
                assert!(options.external_filter);
                assert_eq!(options.badges, expected_badges);
                assert!(options
                    .actions
                    .iter()
                    .any(|action| action.action == "export"));
                handle
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    pub(crate) async fn load_git_runtime(root: &Path) -> Runtime {
        load_git_runtime_source(root, include_str!("../../plugins/git.lua"), "git").await
    }

    pub(super) async fn load_git_runtime_source(
        root: &Path,
        source: &str,
        command: &str,
    ) -> Runtime {
        let mut runtime = Runtime::new_with_permissions(HashMap::from([(
            "git".to_string(),
            PluginPermissions {
                process: vec![command.to_string()],
                ..PluginPermissions::default()
            },
        )]));
        runtime
            .load_plugin_at("git", "red-bundled:///plugins/git.lua", source)
            .await
            .unwrap();
        let mut cwd_request_id = None;
        let mut config_request_id = None;
        let mut info_request_id = None;
        for _ in 0..3 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::GetConfig { request_id, key } if key.as_deref() == Some("cwd") => {
                    cwd_request_id = Some(request_id);
                }
                PluginRequest::GetConfig {
                    request_id,
                    key: None,
                } => config_request_id = Some(request_id),
                PluginRequest::EditorInfo(request_id) => info_request_id = Some(request_id),
                _ => panic!("unexpected Git plugin startup request"),
            }
        }
        runtime
            .resolve_request(
                cwd_request_id.unwrap(),
                serde_json::json!({ "value": root.display().to_string() }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                config_request_id.unwrap(),
                serde_json::json!({ "value": { "executable": "red", "plugin_config": {} } }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                info_request_id.unwrap(),
                serde_json::json!({
                    "theme": {
                        "style": { "fg": null, "bg": null, "bold": false, "italic": false },
                        "ui_style": {
                            "muted": { "fg": null, "bg": null, "bold": false, "italic": false },
                            "popup_title": { "fg": null, "bg": null, "bold": false, "italic": false }
                        },
                        "colors": {}
                    }
                }),
            )
            .await
            .unwrap();
        runtime
    }

    #[cfg(not(windows))]
    async fn next_git_callback_picker(
        runtime: &mut Runtime,
        expected_title: &str,
    ) -> (PickerHandle, Vec<PickerItem>) {
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::OpenCallbackPicker {
                    owner,
                    handle,
                    title,
                    items,
                    ..
                } = request
                {
                    assert_eq!(owner, "git");
                    assert_eq!(title.as_deref(), Some(expected_title));
                    return (handle, items);
                }
            }
            assert!(Instant::now() < deadline, "{expected_title} did not open");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    async fn wait_for_git_dashboard_model(
        runtime: &mut Runtime,
        predicate: impl Fn(&WorkspaceModel) -> bool,
        failure: &str,
    ) -> WorkspaceModel {
        let deadline = Instant::now() + GIT_WAIT;
        let mut observed = "no workspace update".to_string();
        loop {
            pump_process_events(runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { id, model } = request {
                    assert_eq!(id, "git-dashboard");
                    if predicate(&model) {
                        return model;
                    }
                    observed = format!(
                        "rows={:?}, detail={:?}, status={:?}",
                        model
                            .rows
                            .iter()
                            .map(|row| {
                                (
                                    &row.id,
                                    row.segments
                                        .iter()
                                        .map(|segment| &segment.text)
                                        .collect::<Vec<_>>(),
                                )
                            })
                            .collect::<Vec<_>>(),
                        model
                            .detail_document
                            .as_ref()
                            .map(|document| &document.path),
                        model.status
                    );
                }
            }
            assert!(Instant::now() < deadline, "{failure}: {observed}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    async fn open_git_dashboard_commit(runtime: &mut Runtime, subject: &str) {
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(runtime).await.unwrap();
            drain_requests();
            if runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("git")
                == 0
            {
                break;
            }
            assert!(Instant::now() < deadline, "Git dashboard did not settle");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "l", "focus": "rows", "row": null }),
            )
            .await
            .unwrap();
        let (log_handle, commits) = next_git_callback_picker(runtime, "Git log").await;
        let commit = commits
            .iter()
            .find(|item| item.label.contains(subject))
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "commit {subject:?} did not appear in the Git log: {:?}",
                    commits.iter().map(|item| &item.label).collect::<Vec<_>>()
                )
            });
        let title = commit.label.clone();
        assert!(runtime
            .notify_picker(log_handle, PickerCallback::Selected(commit))
            .unwrap());
        let (action_handle, actions) = next_git_callback_picker(runtime, &title).await;
        assert_eq!(actions.first().map(|item| item.id.as_str()), Some("Open"));
        assert!(actions.iter().any(|item| item.id == "Cherry-pick"));
        assert!(actions.iter().any(|item| item.id == "Revert"));
        assert!(actions.iter().all(|item| item.id != "Show details"));
        let open = actions.into_iter().find(|item| item.id == "Open").unwrap();
        assert!(runtime
            .notify_picker(action_handle, PickerCallback::Selected(open))
            .unwrap());
    }

    #[cfg(not(windows))]
    async fn select_git_dashboard_commit_file(
        runtime: &mut Runtime,
        row: &crate::plugin::WorkspaceRow,
    ) -> WorkspaceModel {
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "down", "focus": "rows", "row": row }),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(70)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify(
                        "timeout:callback",
                        serde_json::json!({ "timer_id": timer_id }),
                    )
                    .await
                    .unwrap();
            }
        }
        let path = row.path.as_deref().unwrap();
        wait_for_git_dashboard_model(
            runtime,
            |model| {
                model
                    .detail_document
                    .as_ref()
                    .is_some_and(|document| document.path == path)
            },
            "selected commit file did not render a structured diff",
        )
        .await
    }

    #[test]
    fn legacy_git_bridge_uses_bundled_lua_and_normalizes_options() {
        let mut host = RedHost::new(HashMap::new());
        let status = host
            .call_git_core(
                "parse_status",
                &[Value::String(
                    "# branch.head native\0? src/new file.rs\0".to_string(),
                )],
            )
            .unwrap()
            .to_json();
        assert_eq!(status["head"], "native");
        assert_eq!(status["untracked"][0]["path"], "src/new file.rs");
        assert!(status["untracked"][0]["original_path"].is_null());

        let commit = host
            .call_git_core(
                "parse_commit_files",
                &[Value::String(
                    "M\0changed.rs\0R100\0old name.rs\0new name.rs\0D\0removed.rs\0".to_string(),
                )],
            )
            .unwrap()
            .to_json();
        assert_eq!(commit["entries"].as_array().unwrap().len(), 3);
        assert_eq!(commit["entries"][1]["path"], "new name.rs");
        assert_eq!(commit["entries"][1]["original_path"], "old name.rs");
        assert_eq!(commit["entries"][2]["x"], "D");
        assert_eq!(commit["truncated"], false);

        let document = host
            .call_git_core(
                "detail_document",
                &[
                    Value::String(
                        "diff --git a/file.rs b/file.rs\n--- a/file.rs\n+++ b/file.rs\n@@ -1 +1 @@\n-old\n+new"
                            .to_string(),
                    ),
                    Value::String("file.rs".to_string()),
                    Value::String("unstaged".to_string()),
                ],
            )
            .unwrap()
            .to_json();
        assert!(document["lines"][3]["old_line"].is_null());
        assert_eq!(document["lines"][4]["old_line"], 1);
        assert!(document["lines"][4]["new_line"].is_null());
        assert_eq!(document["lines"][5]["new_line"], 1);

        let error = host.call_git_core("not_an_operation", &[]).unwrap_err();
        assert!(
            error.to_string().contains("unknown Git core operation"),
            "{error}"
        );
    }

    #[test]
    fn git_core_detail_bounds_large_previews_and_reports_full_counts() {
        let patch = format!("diff --git a/large.txt b/large.txt\n--- a/large.txt\n+++ b/large.txt\n@@ -1 +1,15001 @@\n-old\n{}", "+new\n".repeat(15001));
        let mut host = RedHost::new(HashMap::new());
        let document = host
            .call_git_core(
                "detail_document",
                &[
                    Value::String(patch),
                    Value::String("large.txt".to_string()),
                    Value::String("unstaged".to_string()),
                ],
            )
            .unwrap()
            .to_json();
        assert_eq!(document["lines"].as_array().unwrap().len(), 1000);
        assert_eq!(document["added"], 15001);
        assert_eq!(document["removed"], 1);
        assert_eq!(document["total_lines"], 15006);
        assert_eq!(document["truncated"], true);
    }

    #[test]
    fn neotree_keeps_path_helpers_in_lua_and_renders_rows_in_rust() {
        let mut host = RedHost::new(HashMap::new());
        let statuses = host
            .call_neotree_core(
                "status_entries",
                &[Value::from_json(serde_json::json!({
                    "/repo/src": "conflict",
                    "/repo": "modified",
                    "/repo/main.rs": "modified",
                    "/repo/invalid": 42
                }))],
            )
            .unwrap();
        assert_eq!(
            statuses.to_json(),
            serde_json::json!([
                { "path": "/repo", "status": "modified" },
                { "path": "/repo/main.rs", "status": "modified" },
                { "path": "/repo/src", "status": "conflict" }
            ])
        );

        let rows = host
            .call_neotree_core(
                "build_rows",
                &[
                    Value::String("/repo".to_string()),
                    Value::from_json(serde_json::json!([{
                        "path": ".",
                        "entries": [
                            { "name": "src", "path": "./src", "kind": "directory" },
                            { "name": "main.rs", "path": "./main.rs", "kind": "file" }
                        ],
                        "notice": "Cannot read · R retry"
                    }, { "path": "./src", "entries": [] }])),
                    Value::from_json(serde_json::json!([".", "./src"])),
                    Value::from_json(serde_json::json!(["./main.rs"])),
                    Value::from_json(serde_json::json!([{
                        "path": "./src",
                        "action": "move"
                    }])),
                    Value::String("/repo".to_string()),
                    statuses,
                ],
            )
            .unwrap()
            .to_json();
        assert!(rows[0]["right_segments"].as_array().unwrap().is_empty());
        assert_eq!(rows[1]["segments"][0]["text"], "✂ ");
        assert!(rows[1]["right_segments"].as_array().unwrap().is_empty());
        assert_eq!(
            rows[1]["segments"][2]["semantic"]["foreground"][0],
            "symbolIcon.folderForeground"
        );
        assert_eq!(
            rows[1]["segments"][3]["semantic"]["foreground"][0],
            "gitDecoration.conflictingResourceForeground"
        );
        assert_eq!(rows[2]["segments"][0]["text"], "✓ ");
        assert_eq!(rows[2]["segments"][2]["text"], " ");
        assert_eq!(
            rows[2]["segments"][2]["semantic"]["foreground"][0],
            "terminal.ansiBrightYellow"
        );
        assert_eq!(
            rows[2]["segments"][3]["semantic"]["foreground"][0],
            "gitDecoration.modifiedResourceForeground"
        );
        assert_eq!(rows[3]["id"], "notice:.");
        assert_eq!(
            rows[3]["segments"].as_array().unwrap().last().unwrap()["text"],
            "Cannot read · R retry"
        );

        let error = host
            .call_neotree_core("status_entries", &[Value::String("invalid".to_string())])
            .unwrap_err();
        assert!(
            error.to_string().contains("status index must be an object"),
            "{error}"
        );
        let error = host.call_neotree_core("not_an_operation", &[]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown Neo-tree core operation"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn plugins_can_publish_a_native_tree_without_neotree() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "outline",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "Outline",
    run = function(ctx)
        ctx.ui.update_tree_panel("outline", {
            root = { id = "symbols", kind = "directory", segments = { { text = "Symbols" } } },
            children = { {
                parent = "symbols",
                rows = { { id = "fn:main", kind = "file", segments = { { text = "main" } } } },
            } },
            expanded = { "symbols" },
        })
    end,
}
"#,
            )
            .unwrap();
        runtime.execute_command("Outline").await.unwrap();
        let PluginRequest::UpdateTreePanel { id, model } = ACTION_DISPATCHER.recv_request() else {
            panic!("expected a native tree update");
        };
        assert_eq!(id, "outline");
        assert_eq!(model.len(), 2);
        assert_eq!(model.row(1).unwrap().id, "fn:main");
        assert_eq!(model.row(1).unwrap().path, None);
        assert_eq!(model.row(1).unwrap().segments.last().unwrap().text, "main");
    }

    #[test]
    fn neotree_renders_deep_mostly_clean_workspaces_within_the_instruction_budget() {
        let workspace = "/Users/developer/code/workspace-with-a-realistic-deep-monorepo";
        let root_entries = std::iter::once(serde_json::json!({
            "name": "codex-rs",
            "path": "./codex-rs",
            "kind": "directory",
        }))
        .chain((0..47).map(|index| {
            serde_json::json!({
                "name": format!("workspace-directory-{index:03}"),
                "path": format!("./workspace-directory-{index:03}"),
                "kind": "directory",
            })
        }))
        .collect::<Vec<_>>();
        let crate_entries = (0..118)
            .map(|index| {
                serde_json::json!({
                    "name": format!("crate-{index:03}"),
                    "path": format!("./codex-rs/crate-{index:03}"),
                    "kind": "directory",
                })
            })
            .chain(std::iter::once(serde_json::json!({
                "name": "tui",
                "path": "./codex-rs/tui",
                "kind": "directory",
            })))
            .collect::<Vec<_>>();
        let source_entries = std::iter::once(serde_json::json!({
            "name": "tui",
            "path": "./codex-rs/tui/src/tui",
            "kind": "directory",
        }))
        .chain((0..149).map(|index| {
            serde_json::json!({
                "name": format!("source-file-{index:03}.rs"),
                "path": format!("./codex-rs/tui/src/source-file-{index:03}.rs"),
                "kind": "file",
            })
        }))
        .collect::<Vec<_>>();
        let tui_entries = std::iter::once(serde_json::json!({
            "name": "screen_size.rs",
            "path": "./codex-rs/tui/src/tui/screen_size.rs",
            "kind": "file",
        }))
        .chain((0..14).map(|index| {
            serde_json::json!({
                "name": format!("tui-file-{index:03}.rs"),
                "path": format!("./codex-rs/tui/src/tui/tui-file-{index:03}.rs"),
                "kind": "file",
            })
        }))
        .collect::<Vec<_>>();
        let statuses = std::iter::once(serde_json::json!({
            "path": "codex-rs/tui/src/tui/screen_size.rs",
            "absolute_path": format!("{workspace}/codex-rs/tui/src/tui/screen_size.rs"),
            "status": "modified",
        }))
        .chain((0..15).map(|index| {
            serde_json::json!({
                "path": format!("codex-rs/tui/src/source-file-{index:03}.rs"),
                "absolute_path": format!(
                    "{workspace}/codex-rs/tui/src/source-file-{index:03}.rs"
                ),
                "status": "modified",
            })
        }))
        .collect::<Vec<_>>();
        let mut host = RedHost::new(HashMap::new());
        let status_entries = host
            .call_neotree_core(
                "status_entries",
                &[Value::from_json(crate::editor::git_status_index(
                    &statuses, workspace,
                ))],
            )
            .unwrap();

        let rows = host
            .call_neotree_core(
                "build_rows",
                &[
                    Value::String(workspace.to_string()),
                    Value::from_json(serde_json::json!([
                        { "path": ".", "entries": root_entries, "truncated": false },
                        {
                            "path": "./codex-rs",
                            "entries": crate_entries,
                            "truncated": false,
                        },
                        {
                            "path": "./codex-rs/tui",
                            "entries": [{
                                "name": "src",
                                "path": "./codex-rs/tui/src",
                                "kind": "directory",
                            }],
                            "truncated": false,
                        },
                        {
                            "path": "./codex-rs/tui/src",
                            "entries": source_entries,
                            "truncated": false,
                        },
                        {
                            "path": "./codex-rs/tui/src/tui",
                            "entries": tui_entries,
                            "truncated": false,
                        }
                    ])),
                    Value::from_json(serde_json::json!([
                        ".",
                        "./codex-rs",
                        "./codex-rs/tui",
                        "./codex-rs/tui/src",
                        "./codex-rs/tui/src/tui",
                    ])),
                    Value::from_json(serde_json::json!([])),
                    Value::from_json(serde_json::json!([])),
                    Value::String(workspace.to_string()),
                    status_entries,
                ],
            )
            .expect("deep mostly-clean Neo-tree rendering must stay within its instruction budget")
            .to_json();
        let rows = rows.as_array().unwrap();

        assert_eq!(rows.len(), 334, "expanded trees must not be capped");
        assert!(
            rows.iter().all(|row| row["path"].is_string()),
            "complete directory listings must not contain a truncation row"
        );
        let modified_row = rows
            .iter()
            .find(|row| row["id"] == "./codex-rs/tui/src/tui/screen_size.rs")
            .expect("the active file should remain visible while its ancestors are expanded");
        assert_eq!(modified_row["right_segments"][0]["text"], "");
    }

    #[test]
    fn neotree_only_decorates_the_exact_ignored_path() {
        let statuses = [
            serde_json::json!({
                "path": "src/.DS_Store",
                "absolute_path": "/repo/src/.DS_Store",
                "status": "ignored",
            }),
            serde_json::json!({
                "path": "src/lsp/.DS_Store",
                "absolute_path": "/repo/src/lsp/.DS_Store",
                "status": "ignored",
            }),
            serde_json::json!({
                "path": "target/",
                "absolute_path": "/repo/target/",
                "status": "ignored",
            }),
        ];
        let status_index = crate::editor::git_status_index(&statuses, "/repo");
        let mut host = RedHost::new(HashMap::new());
        let status_entries = host
            .call_neotree_core("status_entries", &[Value::from_json(status_index)])
            .unwrap();

        let rows = host
            .call_neotree_core(
                "build_rows",
                &[
                    Value::String("/repo".to_string()),
                    Value::from_json(serde_json::json!([
                        {
                            "path": ".",
                            "entries": [
                                { "name": "src", "path": "./src", "kind": "directory" },
                                { "name": "target", "path": "./target", "kind": "directory" }
                            ],
                            "truncated": false
                        },
                        {
                            "path": "./src",
                            "entries": [
                                { "name": "lsp", "path": "./src/lsp", "kind": "directory" }
                            ],
                            "truncated": false
                        }
                    ])),
                    Value::from_json(serde_json::json!([".", "./src"])),
                    Value::from_json(serde_json::json!([])),
                    Value::from_json(serde_json::json!([])),
                    Value::String("/repo".to_string()),
                    status_entries,
                ],
            )
            .unwrap()
            .to_json();

        assert!(rows[0]["right_segments"].as_array().unwrap().is_empty());
        assert!(rows[1]["right_segments"].as_array().unwrap().is_empty());
        assert!(rows[2]["right_segments"].as_array().unwrap().is_empty());
        assert_eq!(
            rows[2]["segments"].as_array().unwrap().last().unwrap()["semantic"]["foreground"][0],
            "symbolIcon.folderForeground"
        );
        assert_eq!(rows[3]["right_segments"][0]["text"], "");
        assert_eq!(
            rows[3]["segments"].as_array().unwrap().last().unwrap()["semantic"]["foreground"][0],
            "gitDecoration.ignoredResourceForeground"
        );
    }

    #[test]
    fn runtimes_own_independent_request_queues() {
        let first = Runtime::new();
        let second = Runtime::new();

        first.send_request(PluginRequest::Action(Action::Print("first".to_string())));
        second.send_request(PluginRequest::Action(Action::Print("second".to_string())));

        assert!(matches!(
            first.try_recv_request(),
            Some(PluginRequest::Action(Action::Print(message))) if message == "first"
        ));
        assert!(matches!(
            second.try_recv_request(),
            Some(PluginRequest::Action(Action::Print(message))) if message == "second"
        ));
        assert!(first.try_recv_request().is_none());
        assert!(second.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn cancelled_timeout_never_reaches_the_editor_queue() {
        let mut runtime = Runtime::new();
        let timer_id = runtime.schedule_test_timeout(0);

        runtime.cancel_test_timeout(&timer_id);

        assert!(!runtime.poll_timer_callbacks().into_iter().any(|request| {
            matches!(
                request,
                PluginRequest::TimeoutCallback { timer_id: id } if id == timer_id
            )
        }));
    }

    #[tokio::test]
    async fn polling_due_timeouts_preserves_order_and_pending_timers() {
        let mut runtime = Runtime::new();
        let due = (0..128)
            .map(|_| runtime.schedule_test_timeout(0))
            .collect::<Vec<_>>();
        let pending = runtime.schedule_test_timeout(60_000);

        let callbacks = runtime
            .poll_timer_callbacks()
            .into_iter()
            .filter_map(|request| match request {
                PluginRequest::TimeoutCallback { timer_id } if due.contains(&timer_id) => {
                    Some(timer_id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();

        assert_eq!(callbacks, due);
        assert_eq!(runtime.pending_timeout_count(), 1);
        runtime.cancel_test_timeout(&pending);
        assert_eq!(runtime.pending_timeout_count(), 0);
    }

    #[test]
    fn editor_snapshots_share_unchanged_themes_and_preserve_earlier_values() {
        use crate::{
            buffer::Buffer,
            config::Config,
            editor::{Editor, EditorInfo},
            lsp::LspManager,
        };

        let config = Config::default();
        let mut editor = Editor::with_size(
            Box::new(LspManager::new(config.lsp.clone())),
            80,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(None, "a😀z".into())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let mut runtime = Runtime::new();
        let mut publish = |editor: &Editor| {
            editor
                .refresh_plugin_snapshots(&mut runtime, false, false, true)
                .unwrap();
            let info = runtime.inner.lock().unwrap().host.snapshots["editor_info"].clone();
            assert_eq!(info.to_json(), json!(EditorInfo::from(editor)));
            let Value::Object(fields) = info else {
                panic!()
            };
            let Value::Object(theme) = &fields["theme"] else {
                panic!()
            };
            (fields.clone(), theme.clone())
        };
        let (initial, before) = publish(&editor);
        editor.test_set_viewport_cursor(0, 2, 0);
        let (moved, same) = publish(&editor);
        assert!(Arc::ptr_eq(&before, &same));
        assert_eq!(initial["cx"], Value::Int(0));
        assert_eq!(moved["cx"], Value::Int(2));
        assert_eq!(moved["buffers"].to_json()[0]["column"], 5);

        editor.theme.ui_style.popup.bold = !editor.theme.ui_style.popup.bold;
        let (_, changed) = publish(&editor);
        assert!(!Arc::ptr_eq(&before, &changed));
        assert_ne!(before["ui_style"], changed["ui_style"]);
        assert_eq!(before["name"], changed["name"]);
        assert_eq!(initial["theme"].to_json(), json!(Theme::default()));
    }

    #[test]
    fn viewport_publication_only_shares_unchanged_records() {
        let row = |line, text: &str, end_col| crate::plugin::host::ViewportRow {
            screen_row: line,
            line,
            start_col: 0,
            end_col,
            start_grapheme: 0,
            end_grapheme: text.chars().count(),
            first_segment: true,
            indent_width: 0,
            visual_offset: 0,
            text: text.into(),
        };
        let mut runtime = Runtime::new();
        let read = |runtime: &Runtime| {
            let inner = runtime.inner.lock().unwrap();
            let Value::Object(view) = &inner.host.snapshots["viewport_layout"] else {
                panic!()
            };
            let Value::Array(rows) = &view["rows"] else {
                panic!()
            };
            (view["revision"].clone(), rows.clone())
        };
        runtime.set_viewport_snapshot(
            serde_json::json!({"revision": 1}),
            vec![row(0, "A", 1), row(1, "B", 1), row(2, "東", 2)],
        );
        let (first_revision, before) = read(&runtime);
        let next = vec![row(0, "A", 1), row(1, "C", 1), row(2, "東", 1)];
        let expected = serde_json::json!(&next);
        runtime.set_viewport_snapshot(serde_json::json!({"revision": 2}), next);
        let (revision, after) = read(&runtime);
        assert_eq!(first_revision, Value::Int(1));
        assert_eq!(revision, Value::Int(2));
        for (i, (left, right)) in before.iter().zip(after.iter()).enumerate() {
            let (Value::Object(old), Value::Object(new)) = (left, right) else {
                panic!()
            };
            assert_eq!(Arc::ptr_eq(old, new), i == 0);
        }
        assert_eq!(before[1].to_json()["text"], "B");
        assert_eq!(Value::Array(after).to_json(), expected);
        runtime.set_viewport_snapshot(serde_json::json!({"revision": 3}), vec![]);
        assert!(read(&runtime).1.is_empty());
        assert!(runtime.inner.lock().unwrap().host.viewport_rows.is_empty());
    }

    #[test]
    fn viewport_cursor_updates_share_rows_without_mutating_previous_snapshots() {
        let mut host = RedHost::new(HashMap::new());
        host.set_snapshot(
            "viewport_layout",
            serde_json::json!({
                "cursor": { "x": 1, "y": 2 },
                "rows": [{ "line": 0, "text": "unchanged" }],
            }),
        );
        let previous = host.snapshots.get("viewport_layout").unwrap().clone();

        assert!(host.update_viewport_cursor(serde_json::json!({ "x": 4, "y": 5 })));

        let Value::Object(previous) = previous else {
            panic!("expected the previous viewport object");
        };
        let Some(Value::Object(current)) = host.snapshots.get("viewport_layout") else {
            panic!("expected the updated viewport object");
        };
        assert_eq!(
            previous["cursor"].to_json(),
            serde_json::json!({ "x": 1, "y": 2 })
        );
        assert_eq!(
            current["cursor"].to_json(),
            serde_json::json!({ "x": 4, "y": 5 })
        );
        let (Value::Array(previous_rows), Value::Array(current_rows)) =
            (&previous["rows"], &current["rows"])
        else {
            panic!("expected shared viewport rows");
        };
        assert!(Arc::ptr_eq(previous_rows, current_rows));
    }

    #[test]
    fn viewport_cursor_updates_require_an_existing_cursor_snapshot() {
        let mut host = RedHost::new(HashMap::new());
        assert!(!host.update_viewport_cursor(serde_json::json!({ "x": 1 })));

        host.set_snapshot("viewport_layout", serde_json::json!({ "rows": [] }));
        assert!(!host.update_viewport_cursor(serde_json::json!({ "x": 1 })));
    }

    #[tokio::test]
    async fn cancelling_the_earliest_timeout_recomputes_the_next_deadline() {
        let mut runtime = Runtime::new();
        let earliest = runtime.schedule_test_timeout(0);
        let pending = runtime.schedule_test_timeout(60_000);

        runtime.cancel_test_timeout(&earliest);

        assert!(runtime.poll_timer_callbacks().is_empty());
        assert_eq!(runtime.pending_timeout_count(), 1);
        assert!(runtime.inner.lock().unwrap().host.next_timeout_at.is_some());

        runtime.cancel_test_timeout(&pending);
        assert!(runtime.inner.lock().unwrap().host.next_timeout_at.is_none());
    }

    #[tokio::test]
    async fn executes_plugin_command_through_host() {
        drain_requests();

        let source = r#"
local red = require("red")
red.command { name = "Hello", run = function(ctx) ctx.ui.message("hello from plugin") end }
"#;
        let mut runtime = Runtime::new();

        runtime.load_lua_at("test", "init.lua", source).unwrap();
        runtime.execute_command("Hello").await.unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::Action(Action::Print(message)) => {
                assert_eq!(message, "hello from plugin");
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[test]
    fn host_array_extend_appends_json_values_without_mutating_the_source() {
        let mut host = RedHost::new(HashMap::new());
        let source = Value::Array(Arc::new(vec![Value::Int(1), Value::Int(2)]));

        let extended = host
            .test_call(
                "red::extend",
                &[
                    source.clone(),
                    Value::Json(serde_json::json!([{ "value": 3 }, { "value": 4 }])),
                ],
            )
            .unwrap();

        assert_eq!(source.to_json(), serde_json::json!([1, 2]));
        assert_eq!(
            extended.to_json(),
            serde_json::json!([1, 2, { "value": 3 }, { "value": 4 }])
        );

        let error = host
            .test_call("red::extend", &[source, Value::Null])
            .unwrap_err()
            .to_string();
        assert!(error.contains("argument 1 must be an array"), "{error}");
    }

    #[tokio::test]
    async fn registered_commands_include_owner_and_discovery_metadata() {
        let source = r#"
local red = require("red")
local function run() end
red.command {
    name = "ProjectSearch",
    title = "Search project",
    category = "Search",
    aliases = { "ripgrep" },
    scope = "global",
    run = run,
}
red.command { name = "BufferPicker", run = run }
"#;
        let mut runtime = Runtime::new();

        runtime
            .load_lua_at("navigation", "init.lua", source)
            .unwrap();

        let commands = runtime.registered_commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.name.as_str())
                .collect::<Vec<_>>(),
            vec!["BufferPicker", "ProjectSearch"]
        );
        assert_eq!(commands[1].plugin, "navigation");
        assert_eq!(
            commands[1].metadata.title.as_deref(),
            Some("Search project")
        );
        assert_eq!(commands[1].metadata.category.as_deref(), Some("Search"));
        assert_eq!(commands[1].metadata.aliases, vec!["ripgrep"]);
        assert_eq!(commands[0].metadata.scope, CommandScope::Editor);
        assert_eq!(commands[1].metadata.scope, CommandScope::Global);
        assert_eq!(
            runtime.command_scope("BufferPicker"),
            Some(CommandScope::Editor)
        );
        assert_eq!(
            runtime.command_scope("ProjectSearch"),
            Some(CommandScope::Global)
        );
    }

    #[tokio::test]
    async fn command_arguments_dispatch_invocations_and_keep_plain_commands() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "command_arguments",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "Service",
    arguments = true,
    completions = { { "enable", "disable" }, { "local", "workspace" } },
    scope = "global",
    run = function(ctx, command)
        ctx.ui.message(command.name .. "|" .. #command.args .. "|" .. command.raw_args)
    end,
}
red.command {
    name = "Status",
    arguments = true,
    completions = { { "status" } },
    run = function(ctx, command) ctx.ui.message(command.args[1]) end,
}
red.command { name = "Plain", run = function(ctx) ctx.ui.message("plain") end }
"#,
            )
            .unwrap();
        let commands = runtime.registered_commands();
        let service = commands
            .iter()
            .find(|command| command.name == "Service")
            .unwrap();
        assert!(service.metadata.arguments);
        assert_eq!(
            service.metadata.completions,
            [vec!["enable", "disable"], vec!["local", "workspace"]]
        );
        assert_eq!(
            runtime.command_scope("Service enable"),
            Some(CommandScope::Global)
        );
        for (input, expected) in [
            ("Service", "Service|0|"),
            (
                "Service  enable   workspace",
                "Service|2|enable   workspace",
            ),
            ("Status status", "status"),
            ("Plain", "plain"),
        ] {
            runtime.execute_command(input).await.unwrap();
            assert!(
                matches!(ACTION_DISPATCHER.recv_request(),
                PluginRequest::Action(Action::Print(message)) if message == expected),
                "{input}"
            );
        }
        assert!(runtime.execute_command("Plain extra").await.is_err());
        assert!(runtime.command_plugin("Plain extra").is_none());
        assert!(runtime.command_plugin("Plain").is_some());
    }

    #[tokio::test]
    async fn command_arguments_reject_invalid_metadata_before_activation() {
        for source in [
            r#"name = "Bad", completions = { { "one" } }"#,
            r#"name = "Bad", arguments = true, completions = { { "two words" } }"#,
            r#"name = "Bad", arguments = true, completions = { { "" } }"#,
            r#"name = "Bad", args = { value = "unknown" }"#,
            r#"name = "Two words""#,
            r#"title = "Missing name""#,
        ]
        .map(|spec| format!(r#"require("red").command {{ {spec}, run = function() end }}"#))
        {
            let mut runtime = Runtime::new();
            assert!(
                runtime
                    .load_lua_at("invalid_command_arguments", "init.lua", &source)
                    .is_err(),
                "{source}"
            );
            assert!(runtime.command_plugin("Bad").is_none());
        }
    }

    #[tokio::test]
    async fn declared_commands_and_events_carry_metadata_and_run() {
        drain_requests();
        let source = r#"
local red = require("red")
red.command {
    name = "OpenSymbols",
    title = "Open symbols",
    category = "LSP",
    description = "Browse document symbols",
    aliases = { "outline", "symbols" },
    scope = "global",
    run = function(ctx) ctx.ui.message("command") end,
}
local function changed(ctx) ctx.ui.message("event") end
red.on("editor:changed", changed)
red.on("timeout:callback", changed)
"#;
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at("annotated", "init.lua", source)
            .unwrap();

        assert_eq!(
            runtime.command_plugin("OpenSymbols").as_deref(),
            Some("annotated")
        );
        let command = runtime
            .registered_commands()
            .into_iter()
            .find(|command| command.name == "OpenSymbols")
            .unwrap();
        assert_eq!(command.metadata.title.as_deref(), Some("Open symbols"));
        assert_eq!(command.metadata.category.as_deref(), Some("LSP"));
        assert_eq!(
            command.metadata.description.as_deref(),
            Some("Browse document symbols")
        );
        assert_eq!(command.metadata.aliases, ["outline", "symbols"]);
        assert_eq!(command.metadata.scope, CommandScope::Global);

        runtime.execute_command("OpenSymbols").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "command"
        ));
        runtime
            .notify("editor:changed", serde_json::json!({}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "event"
        ));
        runtime
            .notify("timeout:callback", serde_json::json!({}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "event"
        ));
    }

    #[tokio::test]
    async fn state_configuration_lifecycle_and_hidden_commands_work_together() {
        drain_requests();
        let source = r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.state.count = 2
    ctx.state.other = 5
end)
red.configure("plugin_config", function(ctx, event)
    ctx.state.count = ctx.state.count + event.value.increment
end)
red.command {
    name = "Internal",
    visible = false,
    run = function(ctx) ctx.ui.message(ctx.state.count .. ":" .. ctx.state.other) end,
}
red.lifecycle("before_exit", function(ctx, snapshot) ctx.ui.message(snapshot.label) end)
red.lifecycle("deactivate", function(ctx) ctx.ui.message("shutdown") end)
"#;
        let mut runtime = Runtime::new();
        runtime.load_lua_at("typed", "init.lua", source).unwrap();

        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("plugin_config"));
                request_id
            }
            _ => panic!("expected configuration request"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({ "value": { "increment": 3 } }),
            )
            .await
            .unwrap();

        let command = runtime
            .registered_commands()
            .into_iter()
            .find(|command| command.name == "Internal")
            .unwrap();
        assert!(!command.metadata.visible);
        runtime.execute_command("Internal").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "5:5"
        ));

        runtime
            .before_exit(serde_json::json!({ "label": "saving" }))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "saving"
        ));

        runtime.deactivate_all().await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "shutdown"
        ));
    }

    #[tokio::test]
    async fn failed_typed_initializer_discards_staged_commands_and_config_requests() {
        drain_requests();
        let mut runtime = Runtime::new();
        let error = runtime
            .load_plugin(
                "invalid-state",
                r#"
                    struct PluginState { count: i32 }

                    #[red::state]
                    fn initial_state() -> PluginState {
                        return PluginState { count: 1 / 0 };
                    }

                    #[red::config("plugin_config")]
                    fn configured(event: Json) {}

                    #[red::command(name = "Leaked")]
                    fn leaked() {}
                "#,
            )
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("integer division by zero"), "{error}");
        assert!(runtime.registered_commands().is_empty());
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn typed_state_patches_reject_wrong_records_and_unknown_fields() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "patches",
                r#"
                    struct PluginState {
                        count: i32,
                        values: [String],
                    }
                    struct OtherState { count: i32 }

                    #[red::state]
                    fn initial_state() -> PluginState {
                        return PluginState { count: 1, values: ["retained"] };
                    }

                    #[red::command(name = "WrongType")]
                    fn wrong_type() {
                        red::state_patch(OtherState { count: 2 });
                    }

                    #[red::command(name = "UnknownField")]
                    fn unknown_field() {
                        red::state_patch(PluginState { count: 99, missing: 2 });
                    }

                    #[red::command(name = "Update")]
                    fn update() {
                        red::state_patch(PluginState { count: 2 });
                    }

                    #[red::command(name = "Inspect")]
                    fn inspect() {
                        let state: PluginState = red::state();
                        red::execute("Print", state.count + ":" + state.values[0]);
                    }
                "#,
            )
            .await
            .unwrap();

        let wrong_type = runtime
            .execute_command("WrongType")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            wrong_type.contains("requires a typed state record"),
            "{wrong_type}"
        );

        let unknown_field = runtime
            .execute_command("UnknownField")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            unknown_field.contains("no field named `missing`"),
            "{unknown_field}"
        );

        runtime.execute_command("Inspect").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "1:retained"
        ));

        runtime.execute_command("Update").await.unwrap();
        runtime.execute_command("Inspect").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "2:retained"
        ));
    }

    #[tokio::test]
    async fn event_callbacks_decode_nested_records_arrays_and_optional_fields() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "typed-payload",
                r#"
                    struct Child { label: Option<String> }
                    struct Event {
                        child: Child,
                        items: [Child],
                        missing: Option<i32>,
                    }

                    #[red::on("typed:record")]
                    fn received(event: Event) {
                        let label = option_label(event.child.label);
                        let item = option_label(event.items[0].label);
                        let missing = -1;
                        if let Some(value) = event.missing {
                            missing = value;
                        }
                        red::execute("Print", label + ":" + item + ":" + missing);
                    }

                    fn option_label(value: Option<String>) -> String {
                        if let Some(label) = value {
                            return label;
                        }
                        return "none";
                    }
                "#,
            )
            .await
            .unwrap();

        runtime
            .notify(
                "typed:record",
                serde_json::json!({
                    "child": { "label": "root" },
                    "items": [{ "label": null }],
                }),
            )
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "root:none:-1"
        ));
    }

    #[tokio::test]
    async fn event_callbacks_decode_tagged_variants_and_preserve_unknown_payloads() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "typed-variant",
                r#"
                    enum Event {
                        ItemUpdated { id: String, detail: Option<String> },
                        Message(String),
                        Pair(String, Option<i32>),
                        Unknown(Json),
                    }

                    #[red::on("typed:variant")]
                    fn received(event: Event) {
                        match event {
                            Event::ItemUpdated { id, detail } => {
                                let label = "none";
                                if let Some(value) = detail {
                                    label = value;
                                }
                                red::execute("Print", id + ":" + label);
                            }
                            Event::Unknown(value) => {
                                red::execute("Print", "unknown:" + value["type"]);
                            }
                            Event::Message(value) => {
                                red::execute("Print", "message:" + value);
                            }
                            Event::Pair(label, detail) => {
                                let value = -1;
                                if let Some(number) = detail {
                                    value = number;
                                }
                                red::execute("Print", label + ":" + value);
                            }
                        }
                    }
                "#,
            )
            .await
            .unwrap();

        runtime
            .notify(
                "typed:variant",
                serde_json::json!({ "type": "item_updated", "id": "42" }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "42:none"
        ));

        runtime
            .notify(
                "typed:variant",
                serde_json::json!({ "$case": "Message", "$fields": ["ready"] }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "message:ready"
        ));

        runtime
            .notify(
                "typed:variant",
                serde_json::json!({ "$case": "Pair", "$fields": ["count", null] }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "count:-1"
        ));

        runtime
            .notify(
                "typed:variant",
                serde_json::json!({ "type": "future_event" }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "unknown:future_event"
        ));
    }

    #[tokio::test]
    async fn process_callbacks_decode_host_variants_and_optional_exit_codes() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "typed-process",
                r#"
                    #[red::on("typed:process")]
                    fn received(event: ProcessEvent) {
                        match event {
                            ProcessEvent::Stdout { process_id, line, plugin_name } => {
                                red::execute("Print", process_id + ":out:" + line);
                            }
                            ProcessEvent::Stderr { process_id, line, plugin_name } => {
                                red::execute("Print", process_id + ":err:" + line);
                            }
                            ProcessEvent::Exit { process_id, code, plugin_name } => {
                                let exit_code = "none";
                                if let Some(value) = code {
                                    exit_code = "" + value;
                                }
                                red::execute("Print", process_id + ":exit:" + exit_code);
                            }
                            ProcessEvent::Error { process_id, message, plugin_name } => {
                                red::execute("Print", process_id + ":error:" + message);
                            }
                        }
                    }
                "#,
            )
            .await
            .unwrap();

        for (payload, expected) in [
            (
                serde_json::json!({
                    "type": "stdout",
                    "plugin_name": "typed-process",
                    "process_id": "7",
                    "line": "ready",
                }),
                "7:out:ready",
            ),
            (
                serde_json::json!({
                    "type": "exit",
                    "plugin_name": "typed-process",
                    "process_id": "7",
                    "code": 0,
                }),
                "7:exit:0",
            ),
            (
                serde_json::json!({
                    "type": "exit",
                    "plugin_name": "typed-process",
                    "process_id": "8",
                    "code": null,
                }),
                "8:exit:none",
            ),
            (
                serde_json::json!({
                    "type": "exit",
                    "plugin_name": "typed-process",
                    "process_id": "9",
                }),
                "9:exit:none",
            ),
        ] {
            runtime.notify("typed:process", payload).await.unwrap();
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::Action(Action::Print(message)) => assert_eq!(message, expected),
                _ => panic!("expected typed process event response"),
            }
        }
    }

    #[tokio::test]
    async fn request_callbacks_decode_optional_record_responses() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "typed-request",
                r#"
                    struct Snapshot { path: String }

                    #[red::command(name = "ReadTypedSnapshot")]
                    fn read() {
                        red::request("GetConfig", received, "snapshot");
                    }

                    fn received(snapshot: Option<Snapshot>) {
                        match snapshot {
                            Some(value) => red::execute("Print", value.path),
                            None => red::execute("Print", "missing"),
                        }
                    }
                "#,
            )
            .await
            .unwrap();

        for (payload, expected) in [
            (serde_json::Value::Null, "missing"),
            (
                serde_json::json!({ "path": "/repo/main.rs" }),
                "/repo/main.rs",
            ),
        ] {
            runtime.execute_command("ReadTypedSnapshot").await.unwrap();
            let request_id = match ACTION_DISPATCHER.recv_request() {
                PluginRequest::GetConfig { request_id, .. } => request_id,
                _ => panic!("expected typed snapshot request"),
            };
            runtime.resolve_request(request_id, payload).await.unwrap();
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::Action(Action::Print(message)) => assert_eq!(message, expected),
                _ => panic!("expected typed snapshot response"),
            }
        }
    }

    #[test]
    fn host_json_serialization_unwraps_nested_options_and_preserves_other_variants() {
        let record = Value::Struct {
            type_name: "OptionalRecord".to_string(),
            fields: Arc::new(BTreeMap::from([
                ("present".to_string(), Value::option(Some(Value::Int(7)))),
                ("missing".to_string(), Value::option(None)),
                (
                    "nested".to_string(),
                    Value::Array(Arc::new(vec![Value::option(Some(Value::String(
                        "nested".to_string(),
                    )))])),
                ),
                (
                    "variant".to_string(),
                    Value::Variant {
                        type_name: "Status".to_string(),
                        case: "Ready".to_string(),
                        fields: Arc::new(vec![Value::option(None)]),
                    },
                ),
            ])),
        };

        assert_eq!(
            record.to_host_json(),
            serde_json::json!({
                "present": 7,
                "missing": null,
                "nested": ["nested"],
                "variant": {
                    "$type": "Status",
                    "$case": "Ready",
                    "$fields": [null],
                },
            })
        );
    }

    #[tokio::test]
    async fn git_core_status_preserves_typed_rename_options_across_host_boundaries() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "typed-git-status",
                r##"
                    struct GitEntry {
                        path: String,
                        original_path: Option<String>,
                        x: String,
                        y: String,
                        kind: String,
                    }

                    struct GitState {
                        head: String,
                        oid: String,
                        upstream: String,
                        ahead: i32,
                        behind: i32,
                        stash_count: i32,
                        staged: [GitEntry],
                        unstaged: [GitEntry],
                        untracked: [GitEntry],
                        conflicted: [GitEntry],
                        truncated: bool,
                    }

                    #[red::command(name = "ReadTypedGitStatus")]
                    fn read() {
                        let output = "# branch.head typed\02 R. N... 100644 100644 100644 abc def R100 src/new.rs\0src/old.rs\0? notes.txt\0";
                        let status: GitState = red::git_core("parse_status", output);
                        let rename = status.staged[0];
                        if let Some(original_path) = rename.original_path {
                            red::execute("Print", rename.path + "←" + original_path);
                        }
                        let untracked = status.untracked[0];
                        if let None = untracked.original_path {
                            red::execute("Print", "untracked:none");
                        }
                        red::execute("SetStorage", "status", status);
                    }
                "##,
            )
            .await
            .unwrap();

        runtime.execute_command("ReadTypedGitStatus").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message))
                if message == "src/new.rs←src/old.rs"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "untracked:none"
        ));
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetPluginStorage { plugin, key, value } => {
                assert_eq!(plugin, "typed-git-status");
                assert_eq!(key, "status");
                assert_eq!(value["staged"][0]["original_path"], "src/old.rs");
                assert!(value["untracked"][0]["original_path"].is_null());
            }
            _ => panic!("expected typed Git status snapshot"),
        }
    }

    #[tokio::test]
    async fn git_core_diff_preserves_typed_optional_line_and_hunk_metadata() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin(
                "typed-git-diff",
                r##"
                    struct GitWorkspaceLineData {
                        path: String,
                        section: String,
                        patch_index: i32,
                        hunk_id: Option<String>,
                    }

                    struct GitWorkspaceDocumentLine {
                        id: String,
                        text: String,
                        kind: String,
                        old_line: Option<i32>,
                        new_line: Option<i32>,
                        hunk_id: Option<String>,
                        data: GitWorkspaceLineData,
                    }

                    struct GitWorkspaceDocument {
                        path: String,
                        lines: [GitWorkspaceDocumentLine],
                    }

                    #[red::command(name = "ReadTypedGitDiff")]
                    fn read() {
                        let patch = "diff --git a/file.rs b/file.rs\n--- a/file.rs\n+++ b/file.rs\n@@ -1 +1 @@\n-old\n+new";
                        let document: GitWorkspaceDocument = red::git_core(
                            "detail_document",
                            patch,
                            "file.rs",
                            "unstaged"
                        );
                        let removed = document.lines[4];
                        if let Some(line) = removed.old_line {
                            red::execute("Print", "old:" + line);
                        }
                        if let None = removed.new_line {
                            red::execute("Print", "old:new-none");
                        }
                        let added = document.lines[5];
                        if let None = added.old_line {
                            red::execute("Print", "new:old-none");
                        }
                        if let Some(line) = added.new_line {
                            red::execute("Print", "new:" + line);
                        }
                        if let Some(hunk) = added.hunk_id {
                            red::execute("Print", "hunk:" + hunk);
                        }
                        red::execute("SetStorage", "document", document);
                    }
                "##,
            )
            .await
            .unwrap();

        runtime.execute_command("ReadTypedGitDiff").await.unwrap();
        for expected in ["old:1", "old:new-none", "new:old-none", "new:1"] {
            assert!(matches!(
                ACTION_DISPATCHER.recv_request(),
                PluginRequest::Action(Action::Print(message)) if message == expected
            ));
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message.starts_with("hunk:")
        ));
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetPluginStorage { plugin, key, value } => {
                assert_eq!(plugin, "typed-git-diff");
                assert_eq!(key, "document");
                assert_eq!(value["lines"][4]["old_line"], 1);
                assert!(value["lines"][4]["new_line"].is_null());
                assert!(value["lines"][5]["old_line"].is_null());
                assert_eq!(value["lines"][5]["new_line"], 1);
                assert!(value["lines"][5]["hunk_id"].is_string());
            }
            _ => panic!("expected typed Git diff snapshot"),
        }
    }

    #[tokio::test]
    async fn lifecycle_state_migration_preserves_reload_order() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "migration",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("state_export", function() return "preserved" end)
red.lifecycle("deactivate", function(ctx) ctx.ui.message("old teardown") end)
"#,
            )
            .unwrap();

        runtime
            .load_lua_at(
                "migration",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx) ctx.ui.message("new activation") end)
red.lifecycle("state_import", function(ctx, saved) ctx.ui.message(saved) end)
"#,
            )
            .unwrap();

        let messages = (0..3)
            .map(|_| match ACTION_DISPATCHER.recv_request() {
                PluginRequest::Action(Action::Print(message)) => message,
                _ => panic!("expected lifecycle print"),
            })
            .collect::<Vec<_>>();
        assert_eq!(messages, ["old teardown", "new activation", "preserved"]);
    }

    #[tokio::test]
    async fn command_collisions_preserve_the_existing_owner() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "first",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Shared", run = function(ctx) ctx.ui.message("first") end }
"#,
            )
            .unwrap();
        let error = runtime
            .load_lua_at(
                "second",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Shared", run = function(ctx) ctx.ui.message("second") end }
red.lifecycle("activate", function(ctx) ctx.ui.message("leaked") end)
"#,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("already registered by first"), "{error}");
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert_eq!(runtime.command_plugin("Shared").as_deref(), Some("first"));
        runtime.execute_command("Shared").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "first"
        ));
    }

    #[tokio::test]
    async fn failed_reload_preserves_previous_commands_and_events() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "annotated-reload",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Stable", run = function(ctx) ctx.ui.message("stable") end }
red.on("editor:changed", function(ctx, event) ctx.ui.message(event.label) end)
"#,
            )
            .unwrap();

        let error = runtime
            .load_lua_at(
                "annotated-reload",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Leaked", run = function(ctx) ctx.ui.message("replacement") end }
red.on("editor:changed", function(ctx) ctx.ui.message("replacement event") end)
red.lifecycle("activate", function() error("plugin failed") end)
"#,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("plugin failed"), "{error}");
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert_eq!(runtime.command_plugin("Leaked"), None);
        runtime.execute_command("Stable").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "stable"
        ));
        runtime
            .notify(
                "editor:changed",
                serde_json::json!({ "label": "original event" }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "original event"
        ));
    }

    #[tokio::test]
    async fn annotation_validation_remains_safe_without_static_typechecking() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.set_typecheck_enabled(false);
        let error = runtime
            .load_plugin(
                "unchecked",
                r#"
                    #[red::command(title = "Missing name")]
                    fn broken() {}
                    pub fn activate() { red::execute("Print", "leaked"); }
                "#,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("requires a nonempty `name`"), "{error}");
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert!(runtime.registered_commands().is_empty());
    }

    #[tokio::test]
    async fn legacy_package_can_declare_its_own_red_module() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("Husk.toml");
        std::fs::write(
            &manifest,
            "[package]\nname='shadow'\nversion='1.0.0'\nentry='main.hk'\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.hk"),
            r#"mod red; pub fn activate() {red::greeting();}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("red.hk"),
            r#"pub fn greeting() -> String { "Hello" }"#,
        )
        .unwrap();
        Runtime::new()
            .load_plugin_package("shadow", &manifest)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn annotated_package_module_commands_register_and_execute() {
        drain_requests();
        let directory = tempfile::tempdir().unwrap();
        let source_directory = directory.path().join("src");
        std::fs::create_dir(&source_directory).unwrap();
        std::fs::write(
            directory.path().join("Husk.toml"),
            "[package]\nname = \"module-annotations\"\nversion = \"0.1.0\"\nentry = \"src/main.hk\"\n",
        )
        .unwrap();
        std::fs::write(
            source_directory.join("main.hk"),
            "mod commands; pub fn activate() {}",
        )
        .unwrap();
        std::fs::write(
            source_directory.join("commands.hk"),
            r#"
                struct ModuleState { opened: i32 }
                struct ModuleEvent { label: Option<String> }

                #[red::state]
                pub fn initial_state() -> ModuleState {
                    return ModuleState { opened: 0 };
                }

                #[red::command(name = "FromModule", title = "Package command")]
                pub fn open() {
                    let state: ModuleState = red::state();
                    red::state_patch(ModuleState { opened: state.opened + 1 });
                    red::execute("Print", "package module: " + red::state().opened);
                }

                #[red::on("package:typed")]
                pub fn received(event: ModuleEvent) {
                    if let Some(label) = event.label {
                        red::execute("Print", "package event: " + label);
                    }
                }
            "#,
        )
        .unwrap();

        let mut runtime = Runtime::new();
        runtime
            .load_plugin_package("module-annotations", &directory.path().join("Husk.toml"))
            .await
            .unwrap();
        runtime.execute_command("FromModule").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "package module: 1"
        ));

        runtime
            .notify("package:typed", serde_json::json!({ "label": "decoded" }))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "package event: decoded"
        ));
    }

    #[tokio::test]
    async fn external_hello_package_registers_its_declarative_command() {
        use std::fs;
        drain_requests();
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("init.lua");
        fs::write(
            &manifest,
            include_str!("../../examples/external-hello-plugin/init.lua"),
        )
        .unwrap();
        fs::write(
            root.path().join("red-plugin.toml"),
            include_str!("../../examples/external-hello-plugin/red-plugin.toml"),
        )
        .unwrap();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin_package("hello-panel", &manifest)
            .await
            .unwrap();

        assert_eq!(
            runtime.command_plugin("HelloPanel").as_deref(),
            Some("hello-panel")
        );
        runtime.execute_command("HelloPanel").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { id, .. } if id == "external-hello"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, .. } if id == "external-hello"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusPanel { id } if id == "external-hello"
        ));
    }

    #[tokio::test]
    async fn plugins_can_drive_the_native_agent_bridge() {
        drain_requests();

        let source = r#"
local red = require("red")
red.command { name = "AgentStart", run = function(ctx) ctx.agent.new_session("/workspace") end }
red.command { name = "AgentAsk", run = function(ctx) ctx.agent.prompt("session-1", "hello") end }
red.command { name = "AgentStop", run = function(ctx) ctx.agent.cancel("session-1") end }
red.command { name = "AgentClose", run = function(ctx) ctx.agent.close_session("session-1") end }
"#;
        let mut runtime = Runtime::new();
        runtime.load_lua_at("test", "init.lua", source).unwrap();

        runtime.execute_command("AgentStart").await.unwrap();
        core_settle(&mut runtime).await;
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentNewSession { cwd } if cwd == Path::new("/workspace")
        ));

        runtime.execute_command("AgentAsk").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentPrompt { session_id, text }
                if session_id == "session-1" && text == "hello"
        ));

        runtime.execute_command("AgentStop").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentCancel { session_id } if session_id == "session-1"
        ));

        runtime.execute_command("AgentClose").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentCloseSession { session_id } if session_id == "session-1"
        ));
    }

    #[tokio::test]
    async fn bundled_agent_command_opens_prompt_and_lazily_starts_session() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("Agent").await.unwrap();
        let history_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "agent");
                assert_eq!(key, "prompt_history");
                request_id
            }
            _ => panic!("expected agent prompt-history request"),
        };
        runtime
            .resolve_request(history_request_id, serde_json::json!({ "value": [] }))
            .await
            .unwrap();
        let composer = recv_agent_composer().0;
        runtime
            .notify_composer(
                composer,
                ComposerCallback::Submitted("explain the workspace".to_string()),
            )
            .unwrap();
        recv_optimistic_agent_start(
            &mut runtime,
            "explain the workspace",
            serde_json::json!(["explain the workspace"]),
            true,
        )
        .await;

        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-lazy" }),
        )
        .await;
        let requests = drain_collect();
        assert!(printed_messages(&requests).contains(&"Agent session started".to_string()));
        assert_eq!(
            sent_agent_prompts(&requests),
            [(
                "session-lazy".to_string(),
                "explain the workspace".to_string()
            )]
        );
        let blocks = last_panel_blocks(&requests);
        assert_eq!(
            blocks
                .iter()
                .filter(|block| block.text == "explain the workspace")
                .count(),
            1,
            "the sent message replaces its queued copy"
        );
        assert!(panel_statuses(&requests).contains(&Some(("Thinking…".to_string(), true))));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SetPluginStorage { plugin, key, .. }
                if plugin == "agent" && key == "transcript"
        )));
    }

    #[tokio::test]
    async fn bundled_agent_progress_keeps_one_flush_deadline_and_separate_messages() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"progress"}),
        )
        .await;
        drain_requests();
        let state = |runtime: &Runtime| runtime.lua_state("agent");
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({"session_id":"progress","text":"first"}),
        )
        .await;
        let timer = state(&runtime)["stream_timer"].clone();
        assert_ne!(timer, "");
        drain_requests();
        for text in [" second", " third"] {
            core_notify(
                &mut runtime,
                "agent:update",
                serde_json::json!({"session_id":"progress","text":text}),
            )
            .await;
            assert_eq!(
                state(&runtime)["stream_timer"],
                timer,
                "a busy stream must not postpone its flush"
            );
        }
        runtime
            .notify("timeout:callback", serde_json::json!({"timer_id":timer}))
            .await
            .unwrap();
        let mut appended = String::new();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::AppendTextPanel { delta, .. } = request {
                appended.push_str(&delta);
            }
        }
        assert_eq!(appended, "first second third");

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({"session_id":"progress","text":" fourth"}),
        )
        .await;
        let timer = state(&runtime)["stream_timer"].clone();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"activity"}),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        assert_eq!(state(&runtime)["stream_delta"], "");
        drain_requests();
        runtime
            .notify("timeout:callback", serde_json::json!({"timer_id":timer}))
            .await
            .unwrap();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(
                !matches!(request, PluginRequest::AppendTextPanel { .. }),
                "full render already contains pending text"
            );
        }
        core_notify(
            &mut runtime,
            "agent:message_completed",
            serde_json::json!({"session_id":"progress","text":"First message."}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({"session_id":"progress","text":"Final"}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:message_completed",
            serde_json::json!({"session_id":"progress","text":"Final answer."}),
        )
        .await;
        let current = state(&runtime);
        let messages: Vec<_> = current["transcript_blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|block| block["kind"] == "agent")
            .map(|block| block["text"].as_str().unwrap())
            .collect();
        assert_eq!(messages, ["First message.", "Final answer."]);
        assert_eq!(current["streaming"], false);
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_shows_editor_receipts_and_command_exits_above_the_answer() {
        use serde_json::json;
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            json!({"session_id": "review"}),
        )
        .await;
        drain_requests();
        submit_agent_prompt(&mut runtime, "edit this file").await;
        core_notify(
            &mut runtime,
            "agent:message_completed",
            json!({"session_id": "review", "text": "Check the result."}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:activity",
            json!({
                "session_id":"review", "update":{"activity":"tool","phase":"finished",
                    "tool_call_id":"attempt","kind":"edit","status":"failed",
                    "title":"Editing x.py", "detail":"invalid_argument"}
            }),
        )
        .await;
        for turn_id in ["stale", "turn-1"] {
            let receipt = json!({"session_id": "review", "turn_id": turn_id, "changes": [{
                "label":"x.py", "path":"/workspace/x.py", "lines":[6, 14],
                "created":false, "saved":false, "added":2, "removed":1
            }]});
            assert!(runtime
                .notify_plugin_isolated("agent", "agent:changes", receipt)
                .is_empty());
        }
        core_notify(
            &mut runtime,
            "agent:activity",
            json!({
                "session_id":"review", "update":{"activity":"tool","phase":"finished",
                    "tool_call_id":"cmd","kind":"tool","status":"failed",
                    "title":"Exit 1 · $ pytest", "detail":"Exit 1 · no tests"}
            }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:completed",
            json!({
                "session_id":"review","turn_id":"turn-1","stop_reason":"completed"
            }),
        )
        .await;
        let mut link = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                let file = blocks
                    .iter()
                    .position(|b| b.text.contains("Modified x.py +2 −1 · Unsaved"));
                let answer = blocks.iter().position(|b| b.text == "Check the result.");
                if let (Some(file), Some(answer)) = (file, answer) {
                    if file < answer
                        && blocks[..answer]
                            .iter()
                            .any(|b| b.text.contains("Exit 1 · $ pytest"))
                    {
                        assert!(blocks[..answer]
                            .iter()
                            .any(|b| b.text.contains("1 issue · 1 retry")));
                        assert!(!blocks[..answer]
                            .iter()
                            .any(|b| b.text.contains("Failed edit")));
                        link = Some(blocks[file].id.clone());
                    }
                }
            }
        }
        runtime
            .notify(
                "panel:event:agent-conversation",
                json!({"action":"activate_block","text":link.expect("review before answer")}),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let mut jumped = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::OpenLocation { location, .. } = request {
                jumped |= location.path == "/workspace/x.py" && location.line == 6;
            }
        }
        assert!(jumped);
    }

    #[tokio::test]
    async fn bundled_agent_shows_a_picture_that_a_tool_opened_once_and_below_its_step() {
        use serde_json::json;
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let session = json!({"session_id": "pictures"});
        core_notify(&mut runtime, "agent:session_created", session).await;
        drain_requests();
        submit_agent_prompt(&mut runtime, "look at the page").await;
        let picture = "![page.png](</work/page.png>)";
        for (phase, status) in [
            ("started", "in_progress"),
            ("finished", "completed"),
            ("finished", "completed"),
        ] {
            let mut update = json!({"activity":"tool", "phase":phase, "status":status,
                "tool_call_id":"view", "kind":"read", "title":"Reading page.png"});
            if phase == "finished" {
                update["picture"] = json!(picture);
            }
            let event = json!({"session_id":"pictures", "update":update});
            core_notify(&mut runtime, "agent:activity", event).await;
        }
        let answer = json!({"session_id":"pictures", "text":"A page."});
        core_notify(&mut runtime, "agent:message_completed", answer).await;
        let done = json!({"session_id":"pictures", "turn_id":"turn-1", "stop_reason":"completed"});
        core_notify(&mut runtime, "agent:completed", done).await;

        let mut last = Vec::new();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                last = blocks;
            }
        }
        let at = |text: &str| {
            let mut found = (0..last.len()).filter(|index| last[*index].text.contains(text));
            let first = found.next().unwrap_or_else(|| panic!("{text} in {last:?}"));
            assert_eq!(found.next(), None, "{text} is there once");
            first
        };
        assert!(at("1 action") < at(picture) && at(picture) < at("A page."));
        let shown = &last[at(picture)];
        assert_eq!(shown.format, crate::plugin::TextPanelBlockFormat::Markdown);
    }

    #[tokio::test]
    async fn bundled_agent_progress_groups_actions_and_retains_failure_details() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"progress"}),
        )
        .await;
        drain_requests();
        let state = |runtime: &Runtime| runtime.lua_state("agent");
        for (id, title, status, detail) in [
            ("a", "Reading first.rs", "completed", "2 ms"),
            ("b", "Reading second.rs", "completed", "3 ms"),
            ("c", "Reading missing.rs", "failed", "File not found"),
        ] {
            // Exercise completion without start as well as bounded output details.
            core_notify(
                &mut runtime,
                "agent:activity",
                serde_json::json!({"session_id":"progress","update":{
                    "session_update":"tool_call_update","tool_call_id":id,"title":title,
                    "kind":"read","status":status,"detail":detail
                }}),
            )
            .await;
        }
        let current = state(&runtime);
        let compact = current["transcript_blocks"][0]["text"].as_str().unwrap();
        assert_eq!(compact, "▸ Activity · 3 actions · 1 issue");
        assert!(!compact.contains("File not found"));
        assert!(!compact.contains("first.rs"));
        let activity_id = current["transcript_blocks"][0]["id"].clone();
        drain_requests();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"activity"}),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let mut expanded = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                expanded |= blocks.iter().any(|block| {
                    block.text.contains("✓ Read first.rs")
                        && block.text.contains("View all details…")
                });
            }
        }
        assert!(expanded);
        runtime.execute_command("AgentActivity").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:message_completed",
            serde_json::json!({"session_id":"progress","text":"Done."}),
        )
        .await;
        core_notify(&mut runtime, "agent:completed", serde_json::json!({"session_id":"progress","stop_reason":"completed","elapsed_ms":1200})).await;
        let current = state(&runtime);
        assert_eq!(current["activity_rows"], serde_json::json!([]));
        assert_eq!(current["activity_history"].as_array().unwrap().len(), 1);
        assert_eq!(current["transcript_blocks"][0]["id"], activity_id);
        assert_eq!(
            current["transcript_blocks"][0]["text"],
            "▸ Activity · 3 actions · 1 issue"
        );
        assert_eq!(current["transcript_blocks"][1]["text"], "Done.");
        assert_eq!(current["transcript_blocks"][2]["text"], "Worked for 1s");
        assert!(current["activity_history"][0]["details"]
            .as_str()
            .unwrap()
            .contains("File not found"));
        assert!(!current["transcript"]
            .as_str()
            .unwrap()
            .contains("File not found"));
        assert!(!current["transcript"]
            .as_str()
            .unwrap()
            .contains("Reading first.rs"));
        assert_eq!(
            current["transcript"]
                .as_str()
                .unwrap()
                .matches("Activity:")
                .count(),
            2
        );
        assert!(current["transcript"]
            .as_str()
            .unwrap()
            .ends_with("Agent: Done.\nActivity: Worked for 1s\n"));
        drain_requests();
        runtime.execute_command("AgentActivity").await.unwrap();
        let mut reopened = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                reopened |= blocks.len() == 4
                    && blocks[1].text.contains("missing.rs — not found")
                    && blocks[2].text == "Done."
                    && blocks[3].text == "Worked for 1s";
            }
        }
        assert!(
            reopened,
            "completed errors remain available above the answer"
        );
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_activity_disclosures_are_per_turn_and_details_are_on_demand() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"activity"}),
        )
        .await;
        let state = |runtime: &Runtime| runtime.lua_state("agent");
        for turn in 0..2 {
            drain_requests();
            submit_agent_prompt(&mut runtime, &format!("turn {turn}")).await;
            for index in 0..8 {
                core_notify(&mut runtime, "agent:activity", serde_json::json!({"session_id":"activity","update":{
                    "session_update":"tool_call_update","tool_call_id":format!("{turn}:{index}"),
                    "title":format!("Reading file{index}.rs"),"full_title":format!("Reading /workspace/src/file{index}.rs"),
                    "kind":"read","status":"failed","detail":"full diagnostic outside workspace"
                }})).await;
            }
            core_notify(
                &mut runtime,
                "agent:message_completed",
                serde_json::json!({"session_id":"activity","text":"Answer"}),
            )
            .await;
            core_notify(&mut runtime, "agent:completed", serde_json::json!({"session_id":"activity","stop_reason":"completed","elapsed_ms":2000})).await;
        }
        let current = state(&runtime);
        let first_id = current["activity_history"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let second_id = current["activity_history"][1]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        drain_requests();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"activate_block","text":first_id}),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let mut found_preview = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                assert!(blocks
                    .iter()
                    .any(|b| b.id == second_id && b.text.starts_with("▸")));
                let preview = blocks
                    .iter()
                    .find(|b| b.id == format!("activity-details:{first_id}"))
                    .unwrap();
                assert_eq!(preview.text.lines().count(), 6);
                assert!(!preview.text.contains("/workspace"));
                assert!(!preview.text.contains("full diagnostic"));
                found_preview = true;
            }
        }
        assert!(found_preview);
        runtime.notify("panel:event:agent-conversation", serde_json::json!({"action":"activate_block","text":format!("activity-details:{first_id}")})).await.unwrap();
        core_settle(&mut runtime).await;
        let mut opened = false;
        let mut inspected = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::OpenWorkspace { id, .. } => opened |= id == "agent-activity",
                PluginRequest::UpdateWorkspace { id, model } if id == "agent-activity" => {
                    assert_eq!(model.rows.len(), 8);
                    let detail = model
                        .detail
                        .iter()
                        .flatten()
                        .map(|s| s.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    inspected |= detail.contains("/workspace/src/file0.rs")
                        && detail.contains("full diagnostic");
                }
                _ => {}
            }
        }
        assert!(opened && inspected);
        assert!(!state(&runtime)["transcript"]
            .as_str()
            .unwrap()
            .contains("full diagnostic"));
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_completion_places_late_activity_before_answer_and_preserves_terminal_errors(
    ) {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"late"}),
        )
        .await;
        let state = |runtime: &Runtime| runtime.lua_state("agent");
        drain_requests();
        submit_agent_prompt(&mut runtime, "explain it").await;
        core_notify(
            &mut runtime,
            "agent:message_completed",
            serde_json::json!({"session_id":"late","text":"The useful answer."}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({"session_id":"late","update":{
                "session_update":"tool_call_update","tool_call_id":"late-read","kind":"read",
                "title":"Reading optional file","status":"failed","detail":"outside workspace"
            }}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({"session_id":"late","stop_reason":"completed","elapsed_ms":19000}),
        )
        .await;
        let current = state(&runtime);
        assert_eq!(
            current["transcript_blocks"][1]["text"],
            "▸ Activity · 1 action · 1 issue"
        );
        assert_eq!(
            current["transcript_blocks"][2]["text"],
            "The useful answer."
        );
        assert_eq!(current["transcript_blocks"][3]["text"], "Worked for 19s");
        assert!(!current["transcript"]
            .as_str()
            .unwrap()
            .contains("outside workspace"));

        drain_requests();
        submit_agent_prompt(&mut runtime, "try another request").await;
        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({"session_id":"late","update":{
                "session_update":"tool_call","tool_call_id":"pending-read","kind":"read",
                "title":"Reading source","status":"in_progress"
            }}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:error",
            serde_json::json!({"session_id":"late","message":"Connection lost"}),
        )
        .await;
        let current = state(&runtime);
        let blocks = current["transcript_blocks"].as_array().unwrap();
        // The failed turn's error comes last, followed only by its recovery choices.
        let last = blocks
            .iter()
            .rev()
            .find(|block| {
                !block["id"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("interruption-choice:")
            })
            .unwrap();
        assert_eq!(last["kind"], "error");
        assert_eq!(last["text"], "Connection lost");
        assert!(blocks
            .iter()
            .any(|block| block["id"] == "interruption-choice:retry"));
        assert!(!blocks.iter().any(|block| block["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Codex stopped before finishing")));
        assert!(current["transcript"]
            .as_str()
            .unwrap()
            .ends_with("Error: Connection lost\n"));
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_completion_preserves_context_hidden_by_clear() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"clear-progress"}),
        )
        .await;
        drain_requests();
        submit_agent_prompt(&mut runtime, "earlier question").await;
        core_notify(
            &mut runtime,
            "agent:message_completed",
            serde_json::json!({"session_id":"clear-progress","text":"Earlier answer."}),
        )
        .await;
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({"session_id":"clear-progress","stop_reason":"completed"}),
        )
        .await;
        runtime.execute_command("AgentClear").await.unwrap();
        drain_requests();
        submit_agent_prompt(&mut runtime, "new question").await;
        core_notify(
            &mut runtime,
            "agent:message_completed",
            serde_json::json!({"session_id":"clear-progress","text":"New answer."}),
        )
        .await;
        core_notify(&mut runtime, "agent:completed", serde_json::json!({"session_id":"clear-progress","stop_reason":"completed","elapsed_ms":2000})).await;
        let current = { runtime.lua_state("agent") };
        assert_eq!(current["transcript"], "You: earlier question\nAgent: Earlier answer.\nYou: new question\nAgent: New answer.\nActivity: Worked for 2s\n");
        assert_eq!(current["transcript_blocks"].as_array().unwrap().len(), 3);
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_activity_decodes_typed_updates_and_ignores_future_variants() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-typed" }),
        )
        .await;
        drain_requests();

        let state = |runtime: &Runtime| runtime.lua_state("agent");

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-typed",
                "update": {
                    "session_update": "agent_thought_chunk",
                    "content": { "text": "inspect imports" },
                },
            }),
        )
        .await;
        assert_eq!(state(&runtime)["thought"], "inspect imports");
        assert_eq!(state(&runtime)["ui_phase"], "thinking");
        drain_requests();

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-typed",
                "update": { "session_update": "agent_thought_chunk" },
            }),
        )
        .await;
        assert_eq!(state(&runtime)["thought"], "inspect imports");
        drain_requests();

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-typed",
                "update": {
                    "session_update": "tool_call",
                    "tool_call_id": "tool-1",
                    "kind": "Read file",
                },
            }),
        )
        .await;
        let current = state(&runtime);
        assert_eq!(current["activity_rows"][0]["title"], "Read file");
        assert_eq!(current["activity_rows"][0]["status"], "in_progress");
        assert_eq!(current["ui_phase"], "tool");
        drain_requests();

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-typed",
                "update": {
                    "session_update": "tool_call_update",
                    "tool_call_id": "tool-1",
                    "status": "completed",
                },
            }),
        )
        .await;
        let current = state(&runtime);
        assert_eq!(current["activity_rows"][0]["title"], "Read file");
        assert_eq!(current["activity_rows"][0]["status"], "completed");
        assert_eq!(current["ui_phase"], "working");
        drain_requests();

        let previous = state(&runtime);
        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-typed",
                "update": { "session_update": "future_host_event", "new_field": 7 },
            }),
        )
        .await;
        assert_eq!(state(&runtime), previous);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "different-session",
                "update": { "session_update": "plan" },
            }),
        )
        .await;
        assert_eq!(state(&runtime), previous);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_completion_splits_tool_summary_from_elapsed_footer_and_persists_both() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-summary" }),
        )
        .await;
        drain_requests();
        submit_agent_prompt(&mut runtime, "explain it").await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-summary",
                "update": {
                    "session_update": "tool_call",
                    "tool_call_id": "tool-1",
                    "title": "Read source",
                    "status": "completed",
                },
            }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({
                "session_id": "session-summary",
                "text": "### Result\n\n**Done.**",
            }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({
                "session_id": "session-summary",
                "stop_reason": "completed",
                "elapsed_ms": 13_000,
            }),
        )
        .await;

        let mut saw_final_blocks = false;
        let mut saw_persisted_summary = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    saw_final_blocks |= id == "agent-conversation"
                        && blocks.len() == 4
                        && blocks[1].kind == crate::plugin::TextPanelBlockKind::Action
                        && blocks[1].text == "▸ Activity · 1 action"
                        && blocks[2].kind == crate::plugin::TextPanelBlockKind::Agent
                        && blocks[2].format == crate::plugin::TextPanelBlockFormat::Markdown
                        && blocks[2].text == "### Result\n\n**Done.**"
                        && blocks[3].kind == crate::plugin::TextPanelBlockKind::Activity
                        && blocks[3].text == "Worked for 13s";
                }
                PluginRequest::SetPluginStorage { plugin, key, value } => {
                    saw_persisted_summary |= plugin == "agent"
                        && key == "transcript"
                        && value.as_str().is_some_and(|text| {
                            text.ends_with("Activity: ▸ Activity · 1 action\nAgent: ### Result\n\n**Done.**\nActivity: Worked for 13s\n")
                        });
                }
                _ => {}
            }
        }
        assert!(
            saw_final_blocks,
            "tool summary must precede the response and elapsed time must follow it"
        );
        assert!(
            saw_persisted_summary,
            "tool summary and elapsed footer must survive transcript restoration"
        );
    }

    #[tokio::test]
    async fn bundled_agent_preserves_conversations_larger_than_the_legacy_limit() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-long" }),
        )
        .await;
        drain_requests();
        submit_agent_prompt(&mut runtime, "keep the complete answer").await;
        drain_requests();

        let response = format!("# Complete response\n\n{}\n\nEND", "a".repeat(21_000));
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({
                "session_id": "session-long",
                "text": response,
            }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({
                "session_id": "session-long",
                "stop_reason": "completed",
                "elapsed_ms": 1_000,
            }),
        )
        .await;

        let mut saw_complete_blocks = false;
        let mut saw_complete_storage = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    saw_complete_blocks |= id == "agent-conversation"
                        && blocks.iter().any(|block| {
                            block.kind == crate::plugin::TextPanelBlockKind::Agent
                                && block.text.starts_with("# Complete response")
                                && block.text.ends_with("END")
                                && block.text.len() > 20_000
                        });
                }
                PluginRequest::SetPluginStorage { plugin, key, value } => {
                    saw_complete_storage |= plugin == "agent"
                        && key == "transcript"
                        && value.as_str().is_some_and(|text| {
                            text.starts_with(
                                "You: keep the complete answer\nAgent: # Complete response",
                            ) && text.contains("\n\nEND\n")
                                && text.len() > 20_000
                        });
                }
                _ => {}
            }
        }
        assert!(
            saw_complete_blocks,
            "the panel must retain the full response"
        );
        assert!(
            saw_complete_storage,
            "persistent history must retain the full response"
        );
    }

    #[tokio::test]
    async fn bundled_agent_plugin_creates_prompts_streams_and_cancels() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        // AgentStart is an alias of AgentNew: it opens the pane and the core
        // starts a thread right away.
        runtime.execute_command("AgentStart").await.unwrap();
        core_settle(&mut runtime).await;
        let requests = drain_collect();
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::CreateTextPanel { id, config }
                if id == "agent-conversation"
                    && config.side == crate::plugin::PanelSide::Left
                    && config.width == 62
                    && config.title.as_deref() == Some("Agent")
                    && config
                        .header_actions
                        .iter()
                        .map(|action| (action.id.as_str(), action.key.as_str()))
                        .eq([
                            ("agent_follow", "Alt-f"),
                            ("sessions", "Alt-s"),
                            ("new", "Alt-n"),
                            ("clear", "Alt-c"),
                            ("close", "Alt-w"),
                        ])
        )));
        assert_eq!(
            requests
                .iter()
                .filter(|request| matches!(
                    request,
                    PluginRequest::AgentNewSession { cwd } if cwd == Path::new("/workspace")
                ))
                .count(),
            1
        );
        let blocks = last_panel_blocks(&requests);
        assert!(
            blocks.len() == 1
                && blocks[0].id == "empty"
                && blocks[0].kind == crate::plugin::TextPanelBlockKind::Activity
                && blocks[0].format == crate::plugin::TextPanelBlockFormat::Plain
        );

        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        let requests = drain_collect();
        assert!(printed_messages(&requests).contains(&"Agent session started".to_string()));

        runtime.execute_command("Agent").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        let submitted = "  inspect the workspace\ninclude all unsaved changes  ";
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "submit", "text": submitted }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let requests = drain_collect();
        // Text is sent exactly as typed, including surrounding whitespace.
        assert_eq!(
            sent_agent_prompts(&requests),
            [("session-1".to_string(), submitted.to_string())]
        );
        let blocks = last_panel_blocks(&requests);
        assert!(
            blocks.len() == 1
                && blocks[0].id == "prompt:1"
                && blocks[0].kind == crate::plugin::TextPanelBlockKind::User
                && blocks[0].format == crate::plugin::TextPanelBlockFormat::Plain
                && blocks[0].text == submitted
        );
        assert!(panel_statuses(&requests).contains(&Some(("Thinking…".to_string(), true))));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SetTextPanelComposerHistory { history, .. } if history == &[submitted]
        )));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SetPluginStorage { plugin, key, value }
                if plugin == "agent" && key == "prompt_history" && value == &serde_json::json!([submitted])
        )));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SetPluginStorage { plugin, key, .. } if plugin == "agent" && key == "transcript"
        )));
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({
                "session_id": "session-1",
                "text": "streamed output",
            }),
        )
        .await;
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, blocks }
                if id == "agent-conversation"
                    && blocks.len() == 2
                    && blocks[1].id == "agent:1"
                    && blocks[1].kind == crate::plugin::TextPanelBlockKind::Agent
                    && blocks[1].format == crate::plugin::TextPanelBlockFormat::Markdown
                    && blocks[1].text.is_empty()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { id, status: Some(status) }
                if id == "agent-conversation"
                    && status.busy
                    && status.label == "Writing…"
                    && status.stream
        ));
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({
                "session_id": "session-1",
                "text": " 👋\nnext line",
            }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(70)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify(
                        "timeout:callback",
                        serde_json::json!({ "timer_id": timer_id }),
                    )
                    .await
                    .unwrap();
            }
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPluginStorage { plugin, key, value }
                if plugin == "agent"
                    && key == "transcript"
                    && value
                        == serde_json::json!("You:   inspect the workspace\ninclude all unsaved changes  \nAgent: streamed output 👋\nnext line")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AppendTextPanel { id, block_id, delta }
                if id == "agent-conversation"
                    && block_id == "agent:1"
                    && delta == "streamed output 👋\nnext line"
        ));

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({
                "session_id": "session-1",
                "text": "\n\ncontinued",
            }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(70)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify(
                        "timeout:callback",
                        serde_json::json!({ "timer_id": timer_id }),
                    )
                    .await
                    .unwrap();
            }
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPluginStorage { plugin, key, .. }
                if plugin == "agent" && key == "transcript"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AppendTextPanel { id, block_id, delta }
                if id == "agent-conversation"
                    && block_id == "agent:1"
                    && delta == "\n\ncontinued"
        ));

        let large_delta = "z".repeat(20_001);
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({
                "session_id": "session-1",
                "text": large_delta,
            }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(70)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify(
                        "timeout:callback",
                        serde_json::json!({ "timer_id": timer_id }),
                    )
                    .await
                    .unwrap();
            }
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPluginStorage { plugin, key, value }
                if plugin == "agent"
                    && key == "transcript"
                    && value.as_str().is_some_and(|text| {
                        text.len() > 20_000 && text.ends_with(large_delta.as_str())
                    })
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AppendTextPanel { id, block_id, delta }
                if id == "agent-conversation"
                    && block_id == "agent:1"
                    && delta == large_delta
        ));

        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({
                "session_id": "session-1",
                "stop_reason": "completed",
                "elapsed_ms": 3_723_000,
            }),
        )
        .await;
        let requests = drain_collect();
        let transcripts = requests
            .iter()
            .filter_map(|request| match request {
                PluginRequest::SetPluginStorage { plugin, key, value }
                    if plugin == "agent" && key == "transcript" =>
                {
                    value.as_str().map(str::to_string)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(transcripts.last().is_some_and(|text| {
            text.ends_with(&format!("{large_delta}\nActivity: Worked for 1h 2m 3s\n"))
        }));
        let blocks = last_panel_blocks(&requests);
        assert!(blocks.last().is_some_and(|block| {
            block.kind == crate::plugin::TextPanelBlockKind::Activity
                && block.text == "Worked for 1h 2m 3s"
        }));
        assert!(blocks
            .get(1)
            .is_some_and(|block| block.kind == crate::plugin::TextPanelBlockKind::Agent));
        assert_eq!(
            panel_statuses(&requests).last(),
            Some(&None),
            "the turn ends idle"
        );

        // Cancelling an idle conversation has nothing to interrupt.
        runtime.execute_command("AgentCancel").await.unwrap();
        core_settle(&mut runtime).await;
        assert!(!drain_collect()
            .iter()
            .any(|request| matches!(request, PluginRequest::AgentCancel { .. })));

        core_notify(
            &mut runtime,
            "agent:permission_requested",
            serde_json::json!({
                "request_id": "permission-1",
                "session_id": "session-1",
                "tool_call": { "tool_call_id": "tool-1" },
                "options": [{
                    "option_id": "allow-once-exact",
                    "name": "Allow once",
                    "kind": "allow_once",
                }],
            }),
        )
        .await;
        let (permission_picker, permission_items) = recv_agent_picker("Agent permission");
        runtime
            .notify_picker(
                permission_picker,
                PickerCallback::Selected(permission_items[0].clone()),
            )
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentPermissionResponse {
                request_id,
                option_id: Some(option_id),
            } if request_id == "permission-1" && option_id == "allow-once-exact"
        ));

        runtime.execute_command("AgentHistory").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::OpenWorkspace { id, .. } if id == "agent-history"
        ));
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::EditHistory { request_id, .. } => request_id,
            _ => panic!("expected attributed history request"),
        };
        runtime
            .resolve_request(request_id, serde_json::json!({ "entries": [] }))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateWorkspace { id, .. } if id == "agent-history"
        ));
        runtime
            .notify(
                "workspace:event:agent-history",
                serde_json::json!({
                    "action": "escape",
                    "row": {
                        "data": {
                            "transaction_id": "transaction-1",
                            "edits": []
                        }
                    }
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CloseWorkspace { id } if id == "agent-history"
        ));
    }

    #[tokio::test]
    async fn bundled_agent_history_labels_rows_and_shows_a_line_diff() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        drain_requests();
        let entry = |id: &str, kind: &str, file: &str, applied: bool| {
            let mut entry = serde_json::json!({
                "transaction_id": id,
                "label": "edit",
                "current": false,
                "applied": applied,
                "origin": { "kind": kind },
                "file": file,
                "age": "5m ago",
                "added": 1,
                "removed": 1,
                "edits": [],
                "document": {
                    "path": format!("/workspace/{file}"),
                    "lines": [
                        { "id": format!("{id}:0"), "text": "@@ -41,2 +41,2 @@", "kind": "hunk" },
                        { "id": format!("{id}:1"), "text": "    Ok(whole * 100 + frac)", "kind": "removed", "old_line": 42 },
                        { "id": format!("{id}:2"), "text": "    Ok(whole * 100 + sign * frac)", "kind": "added", "new_line": 42 },
                    ],
                    "added": 1, "removed": 1, "total_lines": 3, "truncated": false,
                },
            });
            if kind == "agent" {
                entry["origin"] = serde_json::json!({
                    "kind": "agent", "session_id": "s", "turn_id": "t"
                });
                entry["turn"] = serde_json::json!(2);
                entry["prompt"] = serde_json::json!("Fix the sign bug");
            }
            entry
        };
        let history_request = || loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::EditHistory { request_id, scope } => {
                    assert_eq!(scope.as_deref(), Some("workspace"));
                    break request_id;
                }
                _ => continue,
            }
        };
        let workspace_update = || loop {
            if let PluginRequest::UpdateWorkspace { id, model } = ACTION_DISPATCHER.recv_request() {
                assert_eq!(id, "agent-history");
                break model;
            }
        };
        let text = |segments: &[crate::plugin::PanelSegment]| {
            segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<String>()
        };

        runtime.execute_command("AgentHistory").await.unwrap();
        let request_id = history_request();
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "entries": [
                        entry("agent-1", "agent", "src/parse.rs", true),
                        entry("user-1", "user", "src/report.rs", false),
                    ],
                    "total": 2,
                }),
            )
            .await
            .unwrap();
        let model = workspace_update();
        assert_eq!(
            text(&model.header),
            "2 edits across 2 files · 1 by the agent"
        );
        assert_eq!(text(&model.rows[0].segments), "◆ src/parse.rs  +1 −1");
        assert_eq!(text(&model.rows[0].right_segments), "turn 2 · 5m ago");
        assert_eq!(text(&model.rows[1].segments), "· src/report.rs  +1 −1");
        assert_eq!(text(&model.rows[1].right_segments), "you · 5m ago · undone");
        let document = model.detail_document.expect("the newest edit is shown");
        assert_eq!(document.path, "/workspace/src/parse.rs");
        assert_eq!(document.lines[2].kind, "added");
        assert_eq!(
            model.detail_title,
            "src/parse.rs · Agent, turn 2 · “Fix the sign bug” · 5m ago"
        );

        // Selecting with the mouse (or any other navigation) shows that row's diff.
        let clicked = serde_json::to_value(&model.rows[1]).unwrap();
        runtime
            .notify(
                "workspace:event:agent-history",
                serde_json::json!({ "action": "mouse_click", "row": clicked }),
            )
            .await
            .unwrap();
        let request_id = history_request();
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "entries": [
                        entry("agent-1", "agent", "src/parse.rs", true),
                        entry("user-1", "user", "src/report.rs", false),
                    ],
                    "total": 2,
                }),
            )
            .await
            .unwrap();
        let model = workspace_update();
        assert_eq!(model.detail_title, "src/report.rs · You · 5m ago");
        assert_eq!(
            model
                .detail_document
                .map(|document| document.path)
                .as_deref(),
            Some("/workspace/src/report.rs")
        );

        runtime
            .notify(
                "workspace:event:agent-history",
                serde_json::json!({ "action": "a", "row": null }),
            )
            .await
            .unwrap();
        let request_id = history_request();
        runtime
            .resolve_request(request_id, serde_json::json!({ "entries": [], "total": 0 }))
            .await
            .unwrap();
        let model = workspace_update();
        assert_eq!(text(&model.header), "0 edits");
        assert!(model.detail_document.is_none());
        assert_eq!(
            model.detail.first().map(|row| text(row)).as_deref(),
            Some("No agent edits yet")
        );

        // A capped history adds a notice row that is not itself an edit.
        runtime
            .notify(
                "workspace:event:agent-history",
                serde_json::json!({ "action": "a", "row": null }),
            )
            .await
            .unwrap();
        let request_id = history_request();
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "entries": [
                        entry("agent-2", "agent", "src/parse.rs", true),
                        entry("user-2", "user", "src/parse.rs", true),
                    ],
                    "total": 700,
                }),
            )
            .await
            .unwrap();
        let model = workspace_update();
        assert_eq!(model.rows.len(), 3);
        assert_eq!(text(&model.header), "2 edits in 1 file · 1 by the agent");
        assert_eq!(
            text(&model.rows[2].segments),
            "… older edits not shown; the history lists the newest 2 of 700"
        );
    }

    #[tokio::test]
    async fn bundled_agent_rejects_a_concurrent_prompt_without_closing_the_active_stream() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();

        submit_agent_prompt(&mut runtime, "first prompt").await;
        let mut first_prompt = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            first_prompt |= matches!(
                request,
                PluginRequest::AgentPrompt { session_id, text }
                    if session_id == "session-1" && text == "first prompt"
            );
        }
        assert!(first_prompt);
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "original output" }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:cancelled",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        let mut cancellation_notice = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::Action(Action::Print(message)) => {
                    cancellation_notice |= message == "Stopping the agent…";
                }
                PluginRequest::AgentCloseSession { .. } => {
                    panic!("cancellation must not close an active stream before completion")
                }
                _ => {}
            }
        }
        assert!(cancellation_notice);
        core_notify(
            &mut runtime,
            "agent:error",
            serde_json::json!({ "message": "replacement session could not be created" }),
        )
        .await;
        let mut setup_status = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::Action(Action::Print(message)) => {
                    setup_status |= message.contains("setup failed while a turn is active");
                }
                PluginRequest::SetPluginStorage { plugin, key, .. }
                    if plugin == "agent" && key == "transcript" =>
                {
                    panic!("unscoped setup failure closed the active transcript")
                }
                PluginRequest::UpdateTextPanel { .. } | PluginRequest::AppendTextPanel { .. } => {
                    panic!("unscoped setup failure changed the active conversation")
                }
                _ => {}
            }
        }
        assert!(setup_status);

        submit_agent_prompt(&mut runtime, "concurrent prompt").await;
        let mut history_saved = false;
        let mut status = false;
        let mut queued_visible = false;
        let mut refreshed = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::SetPluginStorage { plugin, key, value }
                    if plugin == "agent" && key == "prompt_history" =>
                {
                    history_saved = value.as_array().is_some_and(|history| {
                        history.first().and_then(serde_json::Value::as_str)
                            == Some("concurrent prompt")
                    });
                }
                PluginRequest::Action(Action::Print(message)) => {
                    status |= message.contains("follow-up queued");
                }
                PluginRequest::UpdateTextPanel { blocks, .. } => {
                    queued_visible |= blocks.iter().any(|block| {
                        block.kind == crate::plugin::TextPanelBlockKind::Queued
                            && block.text == "concurrent prompt"
                    });
                }
                PluginRequest::Action(Action::Refresh) => {
                    refreshed = true;
                }
                PluginRequest::AgentPrompt { .. } | PluginRequest::AppendTextPanel { .. } => {
                    panic!("concurrent prompt started before the active turn completed")
                }
                _ => {}
            }
        }
        assert!(history_saved);
        assert!(status);
        assert!(queued_visible);
        assert!(refreshed);
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": " still original" }),
        )
        .await;
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
        )
        .await;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::AgentCloseSession { .. } => {
                    panic!("completed cancelled stream must keep its session")
                }
                PluginRequest::AgentPrompt { .. } => {
                    panic!("a cancelled turn must hold queued prompts")
                }
                _ => {}
            }
        }
        runtime.execute_command("AgentSendQueued").await.unwrap();
        core_settle(&mut runtime).await;
        let mut dispatched_prompts = Vec::new();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { blocks, .. } => {
                    assert!(
                        blocks
                            .iter()
                            .filter(|block| block.text == "concurrent prompt")
                            .count()
                            <= 1,
                        "a queued prompt must not duplicate when it is resumed"
                    );
                }
                PluginRequest::AgentPrompt { session_id, text } => {
                    dispatched_prompts.push((session_id, text));
                }
                _ => {}
            }
        }
        assert_eq!(
            dispatched_prompts,
            [("session-1".to_string(), "concurrent prompt".to_string())]
        );
    }

    #[tokio::test]
    async fn bundled_agent_panel_submits_and_drains_followups_in_fifo_order() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "submit", "text": "first prompt" }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let mut first = false;
        let mut focused = false;
        let mut rendered = false;
        let mut busy = false;
        let mut refreshed = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    rendered |= id == "agent-conversation"
                        && blocks.iter().any(|block| block.text == "first prompt");
                }
                PluginRequest::FocusTextPanelComposer { id } => {
                    focused |= id == "agent-conversation";
                }
                PluginRequest::SetTextPanelStatus {
                    id,
                    status: Some(status),
                } => {
                    busy |=
                        id == "agent-conversation" && status.busy && status.label == "Thinking…";
                }
                PluginRequest::Action(Action::Refresh) => {
                    assert!(rendered, "the submitted text must be ready before refresh");
                    assert!(busy, "the busy status must be ready before refresh");
                    refreshed = true;
                }
                PluginRequest::AgentPrompt { session_id, text } => {
                    assert!(
                        refreshed,
                        "the conversation must render before agent dispatch"
                    );
                    first |= session_id == "session-1" && text == "first prompt";
                }
                _ => {}
            }
        }
        assert!(first);
        assert!(focused);
        assert!(rendered);
        assert!(busy);
        assert!(refreshed);

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "first answer" }),
        )
        .await;
        drain_requests();

        for text in ["second prompt", "third prompt"] {
            runtime
                .notify(
                    "panel:event:agent-conversation",
                    serde_json::json!({ "action": "submit", "text": text }),
                )
                .await
                .unwrap();
            core_settle(&mut runtime).await;
        }
        let mut queued = 0;
        let mut refreshes = 0;
        let mut second_visible = false;
        let mut third_visible = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    assert_eq!(id, "agent-conversation");
                    // Follow-ups held behind the running turn render as queued cards.
                    second_visible |= blocks.iter().any(|block| {
                        block.kind == crate::plugin::TextPanelBlockKind::Queued
                            && block.text == "second prompt"
                    });
                    third_visible |= blocks.iter().any(|block| {
                        block.kind == crate::plugin::TextPanelBlockKind::Queued
                            && block.text == "third prompt"
                    });
                }
                PluginRequest::Action(Action::Refresh) => {
                    refreshes += 1;
                }
                PluginRequest::Action(Action::Print(message)) => {
                    queued += usize::from(message.contains("follow-up queued"));
                }
                PluginRequest::AgentPrompt { .. } => {
                    panic!("follow-ups must not start while the first turn is active")
                }
                _ => {}
            }
        }
        assert_eq!(queued, 2);
        assert_eq!(refreshes, 2);
        assert!(second_visible);
        assert!(third_visible);

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": " continues" }),
        )
        .await;
        assert!(
            ACTION_DISPATCHER.try_recv_request().is_none(),
            "queueing must not end the active stream"
        );

        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
        )
        .await;
        let mut delivered_second = false;
        let mut refreshed_second = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(
                !matches!(&request, PluginRequest::FocusPanel { .. }),
                "queued follow-ups must not steal panel focus"
            );
            match request {
                PluginRequest::UpdateTextPanel { blocks, .. } => {
                    assert_eq!(
                        blocks
                            .iter()
                            .filter(|block| block.text == "second prompt")
                            .count(),
                        1,
                        "promoting a queued prompt must not duplicate its block"
                    );
                }
                PluginRequest::Action(Action::Refresh) => {
                    refreshed_second = true;
                }
                PluginRequest::AgentPrompt { session_id, text } => {
                    assert!(refreshed_second);
                    delivered_second = session_id == "session-1" && text == "second prompt";
                }
                _ => {}
            }
        }
        assert!(delivered_second);

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "second answer" }),
        )
        .await;
        let mut ordered_before_pending = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                let second_user = blocks
                    .iter()
                    .position(|block| block.text == "second prompt")
                    .unwrap();
                let second_agent = blocks
                    .iter()
                    .position(|block| {
                        // Skip the first answer; user ids come from the core now.
                        block.kind == crate::plugin::TextPanelBlockKind::Agent
                            && block.id != "agent:1"
                    })
                    .unwrap();
                let third_user = blocks
                    .iter()
                    .position(|block| block.text == "third prompt")
                    .unwrap();
                ordered_before_pending = second_user < second_agent && second_agent < third_user;
            }
        }
        assert!(
            ordered_before_pending,
            "the active answer must render before later queued prompts"
        );

        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
        )
        .await;
        let mut delivered_third = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(
                !matches!(&request, PluginRequest::FocusPanel { .. }),
                "queued follow-ups must not steal panel focus"
            );
            if let PluginRequest::AgentPrompt { session_id, text } = request {
                delivered_third = session_id == "session-1" && text == "third prompt";
            }
        }
        assert!(delivered_third);
    }

    #[tokio::test]
    async fn bundled_agent_clear_only_resets_the_visible_view_and_stream_timer() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "submit", "text": "keep the context" }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "first chunk" }),
        )
        .await;
        drain_requests();

        runtime.execute_command("AgentClear").await.unwrap();

        let mut cleared = false;
        let mut status = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    cleared |= id == "agent-conversation" && blocks.is_empty();
                }
                PluginRequest::SetTextPanelComposerState {
                    id,
                    enabled,
                    status: value,
                } => {
                    status |= id == "agent-conversation"
                        && enabled
                        && value
                            .as_deref()
                            .is_some_and(|value| value.contains("context preserved"));
                }
                PluginRequest::SetPluginStorage { plugin, key, value }
                    if plugin == "agent"
                        && key == "transcript"
                        && value == serde_json::json!("") =>
                {
                    panic!("clear must preserve the durable transcript")
                }
                PluginRequest::ClearTextPanelComposer { .. } => {
                    panic!("clear must preserve the current draft")
                }
                PluginRequest::AgentCloseSession { .. } => {
                    panic!("clear must preserve the active session")
                }
                _ => {}
            }
        }
        assert!(cleared);
        assert!(status);
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(runtime.poll_timer_callbacks().is_empty());

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "after clear" }),
        )
        .await;
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, blocks }
                if id == "agent-conversation"
                    && blocks.len() == 1
                    && blocks[0].kind == crate::plugin::TextPanelBlockKind::Agent
        ));
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_open_creates_and_focuses_composer_without_starting_a_session() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("AgentOpen").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { id, .. } if id == "agent-conversation"
        ));
        let history_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "agent");
                assert_eq!(key, "prompt_history");
                request_id
            }
            _ => panic!("expected restored prompt-history request"),
        };
        runtime
            .resolve_request(
                history_request_id,
                serde_json::json!({ "value": ["persisted prompt"] }),
            )
            .await
            .unwrap();
        expect_agent_model_header();
        let _ = expect_default_model_request();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, blocks }
                if id == "agent-conversation"
                    && blocks.len() == 1
                    && blocks[0].text.starts_with("Ask about this workspace")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: true } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelComposerHistory { id, history }
                if id == "agent-conversation" && history == ["persisted prompt"]
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentOpen").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: true } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_shows_the_name_and_session_lists_that_the_core_gives() {
        use crate::{agent_backend::ids::BackendKind, editor::agent_pane_host::AgentPaneHost};
        for (backend, labels) in [
            (
                BackendKind::Codex,
                &["Red", "This workspace", "All Codex"][..],
            ),
            (BackendKind::Claude, &["Claude Code · Red sessions"]),
            (BackendKind::Omp, &["oh-my-pi · This workspace"]),
        ] {
            drain_requests();
            let mut runtime = Runtime::new();
            runtime.load_bundled_plugin("agent").await.unwrap();
            let snapshot = AgentPaneHost::new(backend).snapshot();
            runtime
                .notify("agent:pane_state", serde_json::to_value(&snapshot).unwrap())
                .await
                .unwrap();
            runtime.execute_command("AgentSessions").await.unwrap();
            let mut tabs = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::GetConfig { request_id, .. } => {
                        runtime
                            .resolve_request(request_id, serde_json::json!({"value": "/workspace"}))
                            .await
                            .unwrap();
                    }
                    PluginRequest::EnterTextPanelContext { options, .. } => {
                        assert_eq!(options.tab, options.tabs[0].id);
                        tabs = Some(options.tabs);
                    }
                    _ => {}
                }
            }
            let tabs = tabs.expect("the session browser opens");
            let shown: Vec<_> = tabs.iter().map(|tab| tab.label.as_str()).collect();
            assert_eq!(shown, labels);
        }
    }

    #[tokio::test]
    async fn bundled_agent_corrects_the_name_of_a_pane_restored_before_it_was_known() {
        use crate::{agent_backend::ids::BackendKind, editor::agent_pane_host::AgentPaneHost};
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        runtime
            .notify(
                "editor:panes_restore",
                serde_json::json!({"panels": [{"id": "agent-conversation", "visible": true}]}),
            )
            .await
            .unwrap();
        drain_requests();
        let snapshot = AgentPaneHost::new(BackendKind::Omp).snapshot();
        runtime
            .notify("agent:pane_state", serde_json::to_value(&snapshot).unwrap())
            .await
            .unwrap();
        let title =
            std::iter::from_fn(|| ACTION_DISPATCHER.try_recv_request()).find_map(|request| {
                match request {
                    PluginRequest::SetTextPanelHeaderDetail { detail, .. } => detail,
                    _ => None,
                }
            });
        assert_eq!(title.unwrap().text, "oh-my-pi");
    }

    /// The core describes the agent. A list in the plugin would miss the next one.
    #[test]
    fn bundled_agent_does_not_tell_agents_apart_itself() {
        use crate::agent_backend::ids::BackendKind;
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/agent");
        let mut checked = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|it| it != "lua") {
                continue;
            }
            checked += 1;
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let code = line.split("--").next().unwrap();
                let names_one = BackendKind::all().any(|it| code.contains(it.name()));
                let asks = code
                    .split("pane.backend")
                    .skip(1)
                    .any(|rest| !rest.starts_with("_name"));
                assert!(!names_one && !asks, "{}: {line}", path.display());
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn the_plugin_schema_lists_every_agent() {
        use crate::agent_backend::ids::BackendKind;
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("host_api.json")).unwrap();
        let kinds: Vec<_> = BackendKind::all()
            .map(|kind| {
                let id = serde_json::to_value(kind).unwrap();
                format!("'{}'", id.as_str().unwrap())
            })
            .collect();
        assert_eq!(
            schema["events"]["agent:pane_state"]["backend"],
            kinds.join("|")
        );
    }

    #[tokio::test]
    async fn bundled_agent_session_browser_cycles_scope_and_continues_in_the_same_pane() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        let _catalog = open_unprimed_agent(&mut runtime).await;
        runtime.execute_command("AgentSessions").await.unwrap();
        let cwd_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } if key.as_deref() == Some("cwd") => {
                request_id
            }
            _ => panic!("expected workspace request before entering the panel browser"),
        };
        runtime
            .resolve_request(cwd_request, serde_json::json!({"value": "/workspace"}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::EnterTextPanelContext { id, placeholder, options }
                if id == "agent-conversation"
                    && placeholder == "Search previous sessions…"
                    && options.key == "/workspace"
                    && options.query.is_empty()
                    && options.tab == "red"
                    && options.tab_shortcut == "Alt-s"
                    && options.tabs.iter().map(|tab| tab.id.as_str()).eq(["red", "workspace", "all"])
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelHeaderDetail { id, detail: Some(detail) }
                if id == "agent-conversation"
                    && detail.text == "Previous sessions"
                    && detail.secondary.is_empty()
                    && detail.shortcut.is_none()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, blocks }
                if id == "agent-conversation"
                    && blocks.iter().any(|block| block.id == "session-browser:loading")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { id, status: Some(status) }
                if id == "agent-conversation" && status.busy
        ));
        let initial_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(request.cwd, PathBuf::from("/workspace"));
                assert_eq!(
                    request.scope,
                    crate::agent_backend::types::SessionScope::Red
                );
                assert!(request.query.is_empty());
                request_id
            }
            _ => panic!("expected Red session request"),
        };
        runtime
            .resolve_request(
                initial_request,
                serde_json::json!({"sessions": [], "error": ""}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { id, status: None } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, blocks }
                if id == "agent-conversation"
                    && blocks.iter().any(|block| block.id == "session-browser:empty")
        ));

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"filter_input","text":"needle"}),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        tokio::time::sleep(Duration::from_millis(175)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify("timeout:callback", serde_json::json!({"timer_id":timer_id}))
                    .await
                    .unwrap();
            }
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. } if status.busy
        ));
        let search_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(
                    request.scope,
                    crate::agent_backend::types::SessionScope::Red
                );
                assert_eq!(request.query, "needle");
                request_id
            }
            _ => panic!("expected debounced in-pane session search"),
        };
        runtime
            .resolve_request(
                search_request,
                serde_json::json!({"sessions": [], "error": ""}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: None, .. }
        ));
        // A new query starts over at the first row.
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. } if blocks.is_empty()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. }
                if blocks.iter().any(|block| block.text.contains("searching conversation text"))
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. }
                if status.busy && status.label == "Searching conversation text…"
        ));
        let contents_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(request.query, "needle");
                assert!(request.search_contents);
                request_id
            }
            _ => panic!("titles are listed before the slower text search"),
        };
        runtime
            .resolve_request(
                contents_request,
                serde_json::json!({"sessions": [], "error": ""}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: None, .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. }
                if blocks.iter().any(|block| block.text == "No matching sessions")
        ));

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"context_tab","text":"workspace"}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelHeaderDetail { detail: Some(detail), .. }
                if detail.text == "Previous sessions"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. }
                if blocks.iter().any(|block| block.id == "session-browser:loading")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. } if status.busy
        ));
        let workspace_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(
                    request.scope,
                    crate::agent_backend::types::SessionScope::Workspace
                );
                assert_eq!(request.query, "needle");
                request_id
            }
            _ => panic!("expected workspace session request"),
        };
        let listed_sessions = serde_json::json!({
            "sessions": [
                {
                    "id": "foreign-thread",
                    "cwd": "/workspace",
                    "label": "Earlier conversation",
                    "detail": "2h ago · Codex CLI · workspace",
                    "snippet": "",
                    "source": "Codex CLI",
                    "time_group": "Recent",
                    "is_red": false,
                    "updated_at": 42
                },
                {
                    "id": "another-thread",
                    "cwd": "/workspace",
                    "label": "Another conversation",
                    "detail": "3h ago · Red · workspace",
                    "snippet": "",
                    "source": "Red",
                    "time_group": "Recent",
                    "is_red": true,
                    "resumable": true,
                    "updated_at": 41
                }
            ],
            "error": ""
        });
        runtime
            .resolve_request(workspace_request, listed_sessions.clone())
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: None, .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. } if blocks.is_empty()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. }
                if blocks.iter().any(|block| block.text.contains("Continue in Red"))
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. }
                if status.busy && status.label == "Searching conversation text…"
        ));
        let workspace_contents_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(request.query, "needle");
                assert!(request.search_contents);
                request_id
            }
            _ => panic!("expected the workspace text search"),
        };
        runtime
            .resolve_request(workspace_contents_request, listed_sessions.clone())
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: None, .. }
        ));
        let session_block_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateTextPanel { id, blocks } if id == "agent-conversation" => {
                assert!(blocks.iter().any(|block| {
                    block.id == "session-browser:group:Recent" && block.text == "Recent"
                }));
                let session = blocks
                    .iter()
                    .find(|block| block.id.starts_with("session-browser:session:"))
                    .expect("foreign session is rendered inside the Agent pane");
                assert!(session.text.contains("Earlier conversation"));
                assert!(session.text.contains("Continue in Red"));
                session.id.clone()
            }
            _ => panic!("expected in-pane session blocks"),
        };

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"session_preview","text":session_block_id}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { id, preview: Some(preview) }
                if id == "agent-conversation"
                    && preview.session_id == "foreign-thread"
                    && preview.loading
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        tokio::time::sleep(Duration::from_millis(140)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify("timeout:callback", serde_json::json!({"timer_id":timer_id}))
                    .await
                    .unwrap();
            }
        }
        let first_preview_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionPreview {
                request_id,
                request,
            } => {
                assert_eq!(request.cwd, PathBuf::from("/workspace"));
                assert_eq!(request.session_id, "foreign-thread");
                request_id
            }
            _ => panic!("preview should load only after its debounce"),
        };
        runtime
            .resolve_request(
                first_preview_request,
                serde_json::json!({
                    "session_id":"foreign-thread",
                    "prompt":"Why is startup failing?",
                    "response":"The hook was unavailable.",
                    "error":""
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: Some(preview), .. }
                if preview.prompt == "Why is startup failing?"
                    && preview.response == "The hook was unavailable."
                    && !preview.loading
        ));

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"session_preview","text":session_block_id}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: None, .. }
        ));
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"session_preview","text":session_block_id}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: Some(preview), .. }
                if preview.session_id == "foreign-thread"
                    && preview.response == "The hook was unavailable."
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({
                    "action":"down",
                    "text":"session-browser:session:another-thread"
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: Some(preview), .. }
                if preview.session_id == "another-thread" && preview.loading
        ));
        tokio::time::sleep(Duration::from_millis(140)).await;
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify("timeout:callback", serde_json::json!({"timer_id":timer_id}))
                    .await
                    .unwrap();
            }
        }
        let stale_preview_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionPreview {
                request_id,
                request,
            } if request.session_id == "another-thread" => request_id,
            _ => panic!("selection movement should load the newly focused session"),
        };
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"up","text":session_block_id}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: Some(preview), .. }
                if preview.session_id == "foreign-thread"
                    && preview.response == "The hook was unavailable."
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime
            .resolve_request(
                stale_preview_request,
                serde_json::json!({
                    "session_id":"another-thread",
                    "prompt":"Stale question",
                    "response":"Stale answer",
                    "error":""
                }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"filter_cancel","text":""}),
            )
            .await
            .unwrap();
        let mut exited_picker = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::ExitTextPanelContext { id } = request {
                assert_eq!(id, "agent-conversation");
                exited_picker = true;
            }
        }
        assert!(exited_picker);

        runtime.execute_command("AgentSessions").await.unwrap();
        let other_cwd_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } if key.as_deref() == Some("cwd") => {
                request_id
            }
            _ => panic!("expected workspace request for the other project"),
        };
        runtime
            .resolve_request(other_cwd_request, serde_json::json!({"value":"/other"}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::EnterTextPanelContext { options, .. }
                if options.key == "/other" && options.query.is_empty() && options.tab == "red"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelHeaderDetail { .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. } if status.busy
        ));
        let other_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(request.cwd, PathBuf::from("/other"));
                assert_eq!(
                    request.scope,
                    crate::agent_backend::types::SessionScope::Red
                );
                assert!(request.query.is_empty());
                request_id
            }
            _ => panic!("another workspace must not inherit the previous picker state"),
        };
        runtime
            .resolve_request(other_request, serde_json::json!({"sessions":[],"error":""}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: None, .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { .. }
        ));
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"filter_cancel","text":""}),
            )
            .await
            .unwrap();
        while ACTION_DISPATCHER.try_recv_request().is_some() {}

        runtime.execute_command("AgentSessions").await.unwrap();
        let reopened_cwd_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } if key.as_deref() == Some("cwd") => {
                request_id
            }
            _ => panic!("expected workspace request while reopening the session picker"),
        };
        runtime
            .resolve_request(
                reopened_cwd_request,
                serde_json::json!({"value": "/workspace"}),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::EnterTextPanelContext { id, options, .. }
                if id == "agent-conversation"
                    && options.key == "/workspace"
                    && options.query == "needle"
                    && options.tab == "workspace"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelHeaderDetail { .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. }
                if blocks.iter().any(|block| block.id == "session-browser:loading")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: Some(preview), .. }
                if preview.session_id == "foreign-thread" && preview.loading
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. } if status.busy
        ));
        let reopened_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(
                    request.scope,
                    crate::agent_backend::types::SessionScope::Workspace
                );
                assert_eq!(request.query, "needle");
                request_id
            }
            _ => panic!("expected restored workspace scope and query"),
        };
        runtime
            .resolve_request(reopened_request, listed_sessions)
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: None, .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { blocks, .. }
                if blocks.iter().any(|block| block.id == session_block_id)
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelPreview { preview: Some(preview), .. }
                if preview.session_id == "foreign-thread"
                    && preview.response == "The hook was unavailable."
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelStatus { status: Some(status), .. }
                if status.busy && status.label == "Searching conversation text…"
        ));
        let _reopened_contents_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentSessionRequest {
                request_id,
                request,
            } => {
                assert_eq!(request.query, "needle");
                assert!(request.search_contents);
                request_id
            }
            _ => panic!("expected the restored query to search text too"),
        };

        // Enter must not activate an old row while the new query is debouncing.
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"filter_input","text":"different query"}),
            )
            .await
            .unwrap();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"activate_block","text":session_block_id}),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"filter_input","text":"needle"}),
            )
            .await
            .unwrap();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"activate_block","text":session_block_id}),
            )
            .await
            .unwrap();
        let mut switched = false;
        let mut exited_context = false;
        for _ in 0..8 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::AgentSwitchSession {
                    cwd,
                    session_id,
                    resume,
                } => {
                    assert_eq!(cwd, PathBuf::from("/workspace"));
                    assert_eq!(session_id, "foreign-thread");
                    assert!(!resume);
                    switched = true;
                    break;
                }
                PluginRequest::ExitTextPanelContext { id } => {
                    assert_eq!(id, "agent-conversation");
                    exited_context = true;
                }
                PluginRequest::SetTextPanelStatus { id, .. }
                | PluginRequest::SetTextPanelHeaderDetail { id, .. }
                | PluginRequest::SetTextPanelComposerState { id, .. } => {
                    assert_eq!(id, "agent-conversation");
                }
                _ => panic!("session switch opened another surface"),
            }
        }
        assert!(exited_context);
        assert!(switched);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_toggle_focuses_new_composer_and_restores_reopened_panel() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("AgentToggle").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { id, .. } if id == "agent-conversation"
        ));
        resolve_prompt_history(&mut runtime, serde_json::json!([])).await;
        expect_agent_model_header();
        let _ = expect_default_model_request();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, .. } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelComposerHistory { id, history }
                if id == "agent-conversation" && history.is_empty()
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentToggle").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: false } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusEditor
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentToggle").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: true } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::RestorePanelFocus { id } if id == "agent-conversation"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_close_reopens_without_recreating_and_new_resets_the_session() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();

        runtime.execute_command("AgentClose").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: false } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusEditor
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentOpen").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: true } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentClose").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: false } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusEditor
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentPrompt").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetPanelVisible { id, visible: true } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime.execute_command("AgentNew").await.unwrap();
        core_settle(&mut runtime).await;
        let mut closed = false;
        let mut cleared = false;
        let mut reset_storage = false;
        let mut reset_draft = false;
        let mut started = false;
        let mut focused_composer = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::AgentCloseSession { session_id } => {
                    closed |= session_id == "session-1";
                }
                PluginRequest::UpdateTextPanel { id, blocks } => {
                    cleared |= id == "agent-conversation" && blocks.is_empty();
                }
                PluginRequest::SetPluginStorage { plugin, key, value } => {
                    reset_storage |=
                        plugin == "agent" && key == "transcript" && value == serde_json::json!("");
                }
                PluginRequest::ClearTextPanelComposer { id } => {
                    reset_draft |= id == "agent-conversation";
                }
                PluginRequest::AgentNewSession { cwd } => {
                    assert!(!started, "New starts exactly one session");
                    started = cwd == Path::new("/workspace");
                }
                PluginRequest::FocusTextPanelComposer { id } => {
                    focused_composer |= id == "agent-conversation";
                }
                PluginRequest::GetPluginStorage { key, .. } if key == "prompt_history" => {
                    panic!("New must not open the floating ask popup");
                }
                PluginRequest::CreateTextPanel { .. } => {
                    panic!("new must reuse the existing conversation panel")
                }
                _ => {}
            }
        }
        assert!(closed);
        assert!(cleared);
        assert!(reset_storage);
        assert!(reset_draft);
        assert!(focused_composer);
        assert!(started, "New starts a session immediately");

        // A prompt submitted before thread/start finishes must use that same start.
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({"action":"submit","text":"hello"}),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(!matches!(
                request,
                PluginRequest::AgentNewSession { .. } | PluginRequest::GetConfig { .. }
            ));
        }
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"session-2"}),
        )
        .await;
        let mut submitted = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::AgentPrompt {
                session_id, text, ..
            } = request
            {
                submitted |= session_id == "session-2" && text == "hello";
            }
        }
        assert!(submitted);

        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "late output" }),
        )
        .await;
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn host_accepts_explicit_agent_context_and_exposes_context_requests() {
        drain_requests();
        let source = r#"
local red = require("red")
red.command {
    name = "Ask",
    run = function(ctx)
        ctx.agent.prompt_with_context("session-1", "explain", {
            uri = "file:///workspace/main.rs",
            text = "fn main() {}",
        })
    end,
}
red.command { name = "Context", run = function(ctx) ctx.agent.context() end }
"#;
        let mut runtime = Runtime::new();
        runtime.load_lua_at("test", "init.lua", source).unwrap();

        runtime.execute_command("Ask").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentPromptWithContext { session_id, text, uri, context }
                if session_id == "session-1"
                    && text == "explain"
                    && uri == "file:///workspace/main.rs"
                    && context == "fn main() {}"
        ));
        runtime.execute_command("Context").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::GetAgentContext { .. }
        ));
    }

    /// Submits a follow-up and asserts it reuses `session_id` without a recap.
    async fn assert_follow_up_reuses_session(runtime: &mut Runtime, session_id: &str) {
        submit_agent_prompt(runtime, "next prompt").await;
        let mut reused = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::AgentPrompt {
                    session_id: target,
                    text,
                } => {
                    assert_eq!(target, session_id);
                    assert_eq!(text, "next prompt", "a kept thread needs no recap");
                    reused = true;
                }
                PluginRequest::AgentNewSession { .. } | PluginRequest::AgentCloseSession { .. } => {
                    panic!("a stopped turn must keep its Codex thread")
                }
                _ => {}
            }
        }
        assert!(reused, "follow-up must go to the existing thread");
    }

    async fn agent_runtime_with_session(session_id: &str) -> Runtime {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": session_id }),
        )
        .await;
        drain_requests();
        runtime
    }

    fn collect_requests() -> Vec<PluginRequest> {
        let mut requests = Vec::new();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            requests.push(request);
        }
        requests
    }

    fn sent_prompts(requests: &[PluginRequest]) -> Vec<String> {
        requests
            .iter()
            .filter_map(|request| match request {
                PluginRequest::AgentPrompt { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Runs a turn that streams part of a reply, queues a follow-up, then loses
    /// the app-server, the way the editor reports it.
    async fn agent_runtime_cut_off_mid_reply() -> Runtime {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "write an essay").await;
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "The first half" }),
        )
        .await;
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "submit", "text": "held follow-up" }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:conversation_restore_pending",
            serde_json::json!({
                "thread_id": "session-1",
                "cwd": "/workspace",
                "items": [{"id": "u1", "role": "user", "text": "write an essay"}]
            }),
        )
        .await;
        runtime
    }

    #[tokio::test]
    async fn bundled_agent_keeps_a_cut_off_reply_and_asks_before_sending_anything() {
        let mut runtime = agent_runtime_cut_off_mid_reply().await;
        let requests = collect_requests();
        let blocks = last_panel_blocks(&requests);
        assert!(
            blocks.iter().any(
                |block| block.kind == crate::plugin::TextPanelBlockKind::Agent
                    && block.text == "The first half"
            ),
            "the partial reply stays: {blocks:?}"
        );
        assert!(blocks.iter().any(
            |block| block.kind == crate::plugin::TextPanelBlockKind::Error
                && block.text.contains("Codex stopped before finishing")
                && block.text.contains("still applied")
        ));
        for choice in ["retry", "continue", "dismiss"] {
            let id = format!("interruption-choice:{choice}");
            assert!(
                blocks.iter().any(|block| block.id == id
                    && block.kind == crate::plugin::TextPanelBlockKind::Action),
                "{id} is a keyboard-reachable action"
            );
        }
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::Action(Action::PublishIssue { message, .. }) if message.contains("Space A")
        )));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::AgentResumeSession { session_id, .. } if session_id == "session-1"
        )));

        core_notify(
            &mut runtime,
            "agent:session_restored",
            serde_json::json!({
                "thread_id": "session-1",
                "cwd": "/workspace",
                "items": [{"id": "u1", "role": "user", "text": "write an essay"}]
            }),
        )
        .await;
        let requests = collect_requests();
        assert!(
            sent_prompts(&requests).is_empty(),
            "nothing is sent until the user chooses"
        );
        let blocks = last_panel_blocks(&requests);
        assert!(
            blocks.is_empty() || blocks.iter().any(|block| block.text == "The first half"),
            "the restore does not replace the visible transcript"
        );

        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "activate_block", "text": "interruption-choice:retry" }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let requests = collect_requests();
        let sent = sent_prompts(&requests);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("still applied") && sent[0].ends_with("write an essay"));
        let blocks = last_panel_blocks(&requests);
        assert!(!blocks
            .iter()
            .any(|block| block.id.starts_with("interruption-choice:")));
        assert!(blocks
            .iter()
            .any(|block| block.text.contains("Codex stopped before finishing")));
    }

    #[tokio::test]
    async fn bundled_agent_space_a_asks_what_to_do_with_a_cut_off_reply() {
        let mut runtime = agent_runtime_cut_off_mid_reply().await;
        drain_requests();
        runtime.execute_command("Agent").await.unwrap();
        let requests = collect_requests();
        let picker = requests.iter().find_map(|request| match request {
            PluginRequest::OpenCallbackPicker { title, items, .. }
                if title
                    .as_deref()
                    .is_some_and(|title| title.contains("mid-reply")) =>
            {
                Some(items.iter().map(|item| item.id.clone()).collect::<Vec<_>>())
            }
            _ => None,
        });
        assert_eq!(
            picker.as_deref(),
            Some(
                &[
                    "retry".to_string(),
                    "continue".to_string(),
                    "dismiss".to_string()
                ][..]
            )
        );
    }

    #[tokio::test]
    async fn bundled_agent_leaving_a_cut_off_reply_keeps_follow_ups_paused() {
        let mut runtime = agent_runtime_cut_off_mid_reply().await;
        core_notify(
            &mut runtime,
            "agent:session_restored",
            serde_json::json!({ "thread_id": "session-1", "cwd": "/workspace", "items": [] }),
        )
        .await;
        drain_requests();
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "activate_block", "text": "interruption-choice:dismiss" }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let requests = collect_requests();
        assert!(sent_prompts(&requests).is_empty());
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::Action(Action::Print(message)) if message.contains(":AgentSendQueued")
        )));
        runtime.execute_command("AgentSendQueued").await.unwrap();
        core_settle(&mut runtime).await;
        assert_eq!(sent_prompts(&collect_requests()), ["held follow-up"]);
    }

    #[tokio::test]
    async fn bundled_agent_new_forgets_a_saved_conversation_without_resuming_it() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:conversation_resumable",
            serde_json::json!({
                "thread_id": "saved-thread",
                "cwd": "/workspace",
                "age": "2 hours ago",
                "items": [{"id": "u1", "role": "user", "text": "Remember HERON"}]
            }),
        )
        .await;
        drain_requests();

        runtime.execute_command("AgentNew").await.unwrap();
        core_settle(&mut runtime).await;
        let requests = collect_requests();
        assert!(requests.iter().any(|request| matches!(request,
            PluginRequest::Action(Action::ResolveIssue { owner, key })
            if owner == "agent" && key == "agent:saved-thread"
        )));
        assert!(
            !requests
                .iter()
                .any(|request| matches!(request, PluginRequest::AgentResumeSession { .. })),
            "the thread being forgotten is never resumed first"
        );
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::AgentForgetSession { session_id } if session_id == "saved-thread"
        )));
        assert!(requests
            .iter()
            .any(|request| matches!(request, PluginRequest::AgentNewSession { .. })));

        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "fresh" }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:session_restore_failed",
            serde_json::json!({ "session_id": "saved-thread", "message": "thread not found" }),
        )
        .await;
        let requests = collect_requests();
        assert!(
            !requests.iter().any(|request| matches!(
                request,
                PluginRequest::SetTextPanelComposerState { status: Some(status), .. }
                    if status.contains("Archived conversation")
            ) || matches!(
                request,
                PluginRequest::Action(Action::Print(message)) if message.contains("could not be restored")
            )),
            "a late failure of the forgotten thread leaves the fresh pane alone"
        );
        assert_eq!(
            AGENT_CORE.with(|core| core.borrow().pane.snapshot().session_id),
            Some("fresh".to_string())
        );
    }

    #[tokio::test]
    async fn bundled_agent_a_saved_conversation_that_cannot_resume_says_it_is_archived() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:conversation_resumable",
            serde_json::json!({
                "thread_id": "saved-thread", "cwd": "/workspace", "age": "2 hours ago",
                "items": [{"id": "u1", "role": "user", "text": "Remember HERON"}]
            }),
        )
        .await;
        runtime.execute_command("AgentOpen").await.unwrap();
        core_settle(&mut runtime).await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:session_restore_failed",
            serde_json::json!({ "session_id": "saved-thread", "message": "thread not found" }),
        )
        .await;
        let hints = collect_requests()
            .into_iter()
            .filter_map(|request| match request {
                PluginRequest::SetTextPanelComposerState { status, .. } => Some(status),
                _ => None,
            })
            .collect::<Vec<_>>();
        let last = hints.last().cloned().flatten().unwrap_or_default();
        assert!(last.contains("Archived conversation"), "{hints:?}");
        assert!(!hints
            .iter()
            .flatten()
            .any(|hint| hint.contains("Continuing")));
    }

    #[tokio::test]
    async fn bundled_agent_continues_a_saved_conversation_when_the_pane_opens() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:conversation_resumable",
            serde_json::json!({
                "thread_id": "saved-thread",
                "cwd": "/workspace",
                "age": "2 hours ago",
                "items": [
                    {"id": "u1", "role": "user", "text": "Remember HERON"},
                    {"id": "a1", "role": "agent", "text": "OK"}
                ]
            }),
        )
        .await;
        let requests = collect_requests();
        assert!(
            !requests
                .iter()
                .any(|request| matches!(request, PluginRequest::AgentResumeSession { .. })),
            "nothing starts Codex until the agent is used"
        );

        runtime.execute_command("AgentOpen").await.unwrap();
        core_settle(&mut runtime).await;
        let requests = collect_requests();
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::AgentResumeSession { session_id, .. } if session_id == "saved-thread"
        )));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SetTextPanelComposerState { status: Some(status), .. }
                if status.contains(":AgentNew starts fresh")
        )));
        let blocks = last_panel_blocks(&requests);
        assert!(blocks.iter().any(|block| block.text == "Remember HERON"));
        assert!(blocks
            .iter()
            .any(|block| block.text.contains("left off 2 hours ago")));

        // Red quit before saving the last reply; Codex's history is authoritative.
        core_notify(
            &mut runtime,
            "agent:session_restored",
            serde_json::json!({ "thread_id": "saved-thread", "cwd": "/workspace", "items": [
                {"id": "u1", "role": "user", "text": "Remember HERON"},
                {"id": "a1", "role": "agent", "text": "OK, I will remember HERON."}
            ]}),
        )
        .await;
        let blocks = last_panel_blocks(&collect_requests());
        assert!(blocks
            .iter()
            .any(|block| block.text == "OK, I will remember HERON."));
        assert!(!blocks.iter().any(|block| block.text == "OK"));
        assert!(blocks
            .iter()
            .any(|block| block.text.contains("left off 2 hours ago")));
        runtime
            .notify(
                "panel:event:agent-conversation",
                serde_json::json!({ "action": "submit", "text": "What was the codeword?" }),
            )
            .await
            .unwrap();
        core_settle(&mut runtime).await;
        let requests = collect_requests();
        assert_eq!(
            sent_prompts(&requests),
            ["What was the codeword?"],
            "same thread, no recap"
        );
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::AgentPrompt { session_id, .. } if session_id == "saved-thread"
        )));
    }

    #[tokio::test]
    async fn bundled_agent_ignores_terminal_events_from_an_earlier_turn() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:turn_started",
            serde_json::json!({ "session_id": "session-1", "turn_id": "turn-2" }),
        )
        .await;
        drain_requests();

        for (event, payload) in [
            (
                "agent:completed",
                serde_json::json!({
                    "session_id": "session-1",
                    "turn_id": "turn-1",
                    "stop_reason": "interrupted",
                }),
            ),
            (
                "agent:error",
                serde_json::json!({
                    "session_id": "session-1",
                    "turn_id": "turn-1",
                    "message": "old turn failed",
                }),
            ),
        ] {
            core_notify(&mut runtime, event, payload).await;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::Action(Action::Print(message)) => {
                        panic!("{event} from an earlier turn printed {message:?}")
                    }
                    PluginRequest::SetTextPanelStatus { status: None, .. } => {
                        panic!("{event} from an earlier turn ended the running turn")
                    }
                    _ => {}
                }
            }
        }
    }

    #[tokio::test]
    async fn bundled_agent_announces_turns_that_finish_while_the_pane_is_hidden() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        runtime.execute_command("AgentClose").await.unwrap();
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
        )
        .await;

        let mut announced = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            announced |= matches!(
                request,
                PluginRequest::Action(Action::Print(message))
                    if message == "Agent finished · Space A to view"
            );
        }
        assert!(
            announced,
            "a hidden pane must still report the finished turn"
        );
    }

    #[tokio::test]
    async fn bundled_agent_announces_turns_that_finish_while_a_compact_pane_is_covered() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        let finished = || {
            let mut announced = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                announced |= matches!(
                    request,
                    PluginRequest::Action(Action::Print(message))
                        if message == "Agent finished · Space A to view"
                );
            }
            announced
        };
        for (view, expected) in [("hidden", true), ("visible", false)] {
            runtime
                .notify(
                    "panel:event:agent-conversation",
                    serde_json::json!({ "action": "view", "text": view }),
                )
                .await
                .unwrap();
            drain_requests();
            core_notify(
                &mut runtime,
                "agent:completed",
                serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
            )
            .await;
            assert_eq!(finished(), expected, "pane {view}");
            submit_agent_prompt(&mut runtime, "next prompt").await;
        }
    }

    #[tokio::test]
    async fn bundled_agent_draws_follow_ups_typed_while_a_thread_starts_as_queued() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        drain_requests();
        runtime
            .notify(
                "agent:pane_state",
                serde_json::json!({
                    "phase": "starting", "session_id": null, "turn_id": null, "in_flight": null,
                    "queued": [{"id": "p1", "text": "first"}, {"id": "p2", "text": "second"}],
                    "paused": false, "stop_failed": false, "recap_pending": false,
                }),
            )
            .await
            .unwrap();
        let mut kinds = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                kinds = Some(
                    blocks
                        .iter()
                        .map(|block| (block.text.clone(), block.kind.clone()))
                        .collect::<Vec<_>>(),
                );
            }
        }
        // The first message is being sent as the thread starts; the second waits.
        assert_eq!(
            kinds.unwrap(),
            [
                ("first".to_string(), crate::plugin::TextPanelBlockKind::User),
                (
                    "second".to_string(),
                    crate::plugin::TextPanelBlockKind::Queued
                ),
            ]
        );
    }

    #[tokio::test]
    async fn bundled_agent_clear_keeps_held_follow_ups_dimmed() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        runtime
            .notify(
                "agent:pane_state",
                serde_json::json!({
                    "phase": "idle", "session_id": "session-1", "turn_id": null, "in_flight": null,
                    "queued": [{"id": "p1", "text": "held"}],
                    "paused": true, "stop_failed": false, "recap_pending": false,
                }),
            )
            .await
            .unwrap();
        drain_requests();
        runtime.execute_command("AgentClear").await.unwrap();
        let mut kinds = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                kinds = Some(
                    blocks
                        .iter()
                        .map(|block| block.kind.clone())
                        .collect::<Vec<_>>(),
                );
            }
        }
        assert_eq!(kinds.unwrap(), [crate::plugin::TextPanelBlockKind::Queued]);
    }

    #[tokio::test]
    async fn bundled_agent_names_a_requested_stop_and_gives_each_turn_one_working_verb() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        let mut labels = Vec::new();
        for prompt in ["first prompt", "second prompt"] {
            submit_agent_prompt(&mut runtime, prompt).await;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::SetTextPanelStatus {
                    status: Some(status),
                    ..
                } = request
                {
                    labels.push(status.label);
                }
            }
            core_notify(
                &mut runtime,
                "agent:completed",
                serde_json::json!({ "session_id": "session-1", "stop_reason": "interrupted" }),
            )
            .await;
            let stopped_notice = std::iter::from_fn(|| ACTION_DISPATCHER.try_recv_request())
                .collect::<Vec<_>>()
                .into_iter()
                .any(|request| matches!(request, PluginRequest::Action(Action::Print(message)) if message == "Agent stopped"));
            assert!(stopped_notice);
        }
        assert!(labels.contains(&"Thinking…".to_string()), "{labels:?}");
        assert!(labels.contains(&"Pondering…".to_string()), "{labels:?}");
        let state = { runtime.lua_state("agent") };
        assert!(state["transcript"]
            .as_str()
            .unwrap()
            .ends_with("System: Stopped at your request.\n"));
    }

    #[tokio::test]
    async fn bundled_agent_explains_a_failed_cancel_and_keeps_the_turn_running() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        core_notify(
            &mut runtime,
            "agent:cancelled",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:cancel_failed",
            serde_json::json!({ "session_id": "session-1", "message": "interrupt rejected" }),
        )
        .await;

        let mut explained = false;
        let mut retry_status = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::Action(Action::PublishIssue { message, .. }) => {
                    explained |= message.contains("Could not stop the agent: interrupt rejected");
                }
                PluginRequest::SetTextPanelStatus {
                    status: Some(status),
                    ..
                } => {
                    retry_status |= status.busy && status.label.contains("Ctrl-C to retry");
                }
                PluginRequest::AgentCloseSession { .. } | PluginRequest::AgentPrompt { .. } => {
                    panic!("a failed cancel must leave the running turn alone")
                }
                _ => {}
            }
        }
        assert!(explained && retry_status);
    }

    #[tokio::test]
    async fn bundled_agent_clears_the_archived_hint_once_a_thread_is_live() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:transcript_restored",
            serde_json::json!({ "transcript": "You: earlier\nAgent: answer\n" }),
        )
        .await;
        runtime.execute_command("AgentOpen").await.unwrap();
        core_settle(&mut runtime).await;
        runtime.execute_command("AgentStart").await.unwrap();
        core_settle(&mut runtime).await;
        drain_requests();

        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        assert!(drain_collect().iter().any(|request| matches!(
            request,
            PluginRequest::SetTextPanelComposerState { id, enabled: true, status }
                if id == "agent-conversation" && status.as_deref().unwrap_or_default().is_empty()
        )));
    }

    #[tokio::test]
    async fn bundled_agent_keeps_a_cancelled_session_for_the_next_prompt() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "interrupted" }),
        )
        .await;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(
                !matches!(request, PluginRequest::AgentCloseSession { .. }),
                "an interrupted turn must not close its thread"
            );
        }

        assert_follow_up_reuses_session(&mut runtime, "session-1").await;
    }

    #[tokio::test]
    async fn bundled_agent_late_cancellation_keeps_the_completed_session() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:cancelled",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;

        let mut idle = false;
        let mut stopping = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::AgentCloseSession { .. } => {
                    panic!("late cancellation must keep the session")
                }
                PluginRequest::SetTextPanelStatus { id, status: None } => {
                    idle |= id == "agent-conversation";
                }
                PluginRequest::SetTextPanelStatus {
                    id,
                    status: Some(status),
                } => {
                    stopping |= id == "agent-conversation" && status.label == "Stopping…";
                }
                _ => {}
            }
        }
        assert!(!idle, "a late cancellation changes nothing to re-render");
        assert_eq!(
            AGENT_CORE.with(|core| core.borrow().pane.snapshot().phase),
            crate::editor::agent_pane::AgentPanePhase::Idle,
            "late cancellation must leave the completed turn idle"
        );
        assert!(!stopping, "late cancellation must not restart busy status");

        assert_follow_up_reuses_session(&mut runtime, "session-1").await;
    }

    #[tokio::test]
    async fn bundled_agent_cancellation_before_completion_keeps_the_session() {
        let mut runtime = agent_runtime_with_session("session-1").await;
        submit_agent_prompt(&mut runtime, "first prompt").await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:update",
            serde_json::json!({ "session_id": "session-1", "text": "streamed output" }),
        )
        .await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:cancelled",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        let mut reset_status = false;
        let mut stopping_status = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::SetTextPanelStatus { id, status: None } => {
                    reset_status |= id == "agent-conversation";
                }
                PluginRequest::SetTextPanelStatus {
                    id,
                    status: Some(status),
                } => {
                    if id == "agent-conversation" && status.label == "Stopping…" {
                        assert!(reset_status, "stopping must restart the elapsed timer");
                        stopping_status = status.busy;
                    }
                }
                PluginRequest::AgentCloseSession { .. } => {
                    panic!("cancellation must not close an active stream before completion")
                }
                _ => {}
            }
        }
        assert!(reset_status);
        assert!(stopping_status);
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
        )
        .await;

        let mut transcript_saved = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::AgentCloseSession { .. } => {
                    panic!("completion after cancellation must keep the session")
                }
                PluginRequest::SetPluginStorage { plugin, key, value } => {
                    transcript_saved |= plugin == "agent"
                        && key == "transcript"
                        && value
                            == serde_json::json!("You: first prompt\nAgent: streamed output\n");
                }
                _ => {}
            }
        }
        assert!(transcript_saved, "completed stream must remain in history");

        assert_follow_up_reuses_session(&mut runtime, "session-1").await;
    }

    #[tokio::test]
    async fn bundled_agent_keeps_a_cancelled_session_after_other_terminal_events() {
        for (event, payload, transcript_suffix) in [
            (
                "agent:completed",
                serde_json::json!({ "session_id": "session-1", "stop_reason": "max_tokens" }),
                "System: Agent stopped: max_tokens\n",
            ),
            (
                "agent:error",
                serde_json::json!({ "session_id": "session-1", "message": "turn failed" }),
                "Error: turn failed\n",
            ),
        ] {
            let mut runtime = agent_runtime_with_session("session-1").await;
            submit_agent_prompt(&mut runtime, "first prompt").await;
            drain_requests();
            core_notify(
                &mut runtime,
                "agent:update",
                serde_json::json!({ "session_id": "session-1", "text": "streamed output" }),
            )
            .await;
            drain_requests();
            core_notify(
                &mut runtime,
                "agent:cancelled",
                serde_json::json!({ "session_id": "session-1" }),
            )
            .await;
            drain_requests();
            core_notify(&mut runtime, event, payload).await;

            let mut transcript_saved = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::AgentCloseSession { .. } => {
                        panic!("{event} must keep the cancelled session")
                    }
                    PluginRequest::SetPluginStorage { plugin, key, value } => {
                        transcript_saved |= plugin == "agent"
                            && key == "transcript"
                            && value.as_str().is_some_and(|text| {
                                text.starts_with("You: first prompt\nAgent: streamed output\n")
                                    && text.ends_with(transcript_suffix)
                            });
                    }
                    _ => {}
                }
            }
            assert!(transcript_saved, "{event} must preserve streamed output");

            assert_follow_up_reuses_session(&mut runtime, "session-1").await;
        }
    }

    #[tokio::test]
    async fn bundled_agent_pauses_queued_follow_ups_after_a_stopped_turn() {
        for resume in [true, false] {
            let mut runtime = agent_runtime_with_session("session-1").await;
            submit_agent_prompt(&mut runtime, "first prompt").await;
            drain_requests();
            submit_agent_prompt(&mut runtime, "queued follow-up").await;
            drain_requests();
            core_notify(
                &mut runtime,
                "agent:completed",
                serde_json::json!({ "session_id": "session-1", "stop_reason": "interrupted" }),
            )
            .await;

            let mut paused_status = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::AgentPrompt { .. } => {
                        panic!("a stopped turn must not send queued follow-ups unattended")
                    }
                    PluginRequest::SetTextPanelStatus {
                        id,
                        status: Some(status),
                    } => {
                        paused_status |= id == "agent-conversation"
                            && !status.busy
                            && status.label.contains("1 held · :AgentSendQueued");
                    }
                    _ => {}
                }
            }
            assert!(paused_status, "the panel must explain the paused queue");

            if resume {
                runtime.execute_command("AgentSendQueued").await.unwrap();
                core_settle(&mut runtime).await;
                let mut sent = false;
                while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                    sent |= matches!(
                        request,
                        PluginRequest::AgentPrompt { session_id, text }
                            if session_id == "session-1" && text == "queued follow-up"
                    );
                }
                assert!(sent, "AgentSendQueued must resume the held follow-up");
            } else {
                runtime.execute_command("AgentDiscardQueued").await.unwrap();
                core_settle(&mut runtime).await;
                drain_requests();
                assert_follow_up_reuses_session(&mut runtime, "session-1").await;
            }
        }
    }

    #[tokio::test]
    async fn bundled_agent_start_replaces_the_session_like_new() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();

        runtime.execute_command("AgentStart").await.unwrap();
        core_settle(&mut runtime).await;
        let requests = drain_collect();
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::AgentForgetSession { session_id } if session_id == "session-1"
        )));
        assert_eq!(
            requests
                .iter()
                .filter(|request| matches!(request, PluginRequest::AgentNewSession { .. }))
                .count(),
            1
        );

        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-2" }),
        )
        .await;
        let requests = drain_collect();
        assert!(printed_messages(&requests).contains(&"Agent session started".to_string()));
        assert_eq!(
            AGENT_CORE.with(|core| core.borrow().pane.snapshot().session_id),
            Some("session-2".to_string())
        );
    }

    #[tokio::test]
    async fn bundled_agent_retries_an_unsent_prompt_after_the_live_session_is_lost() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();

        submit_agent_prompt(&mut runtime, "retry this exact prompt").await;
        let mut saw_prompt = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::AgentPrompt { session_id, text } = request {
                assert_eq!(session_id, "session-1");
                assert_eq!(text, "retry this exact prompt");
                saw_prompt = true;
            }
        }
        assert!(saw_prompt);

        core_notify(
            &mut runtime,
            "agent:session_lost",
            serde_json::json!({
                "session_id": "session-1",
                "prompt": "retry this exact prompt",
                "message": "no Codex session is running"
            }),
        )
        .await;
        let requests = drain_collect();
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::AgentArchiveSession { session_id } if session_id == "session-1"
        )));
        assert!(printed_messages(&requests)
            .contains(&"no Codex session is running; retrying the saved prompt".to_string()));
        assert_eq!(
            requests
                .iter()
                .filter(|request| matches!(request, PluginRequest::AgentNewSession { .. }))
                .count(),
            1,
            "the core retries the unsent prompt in a new thread"
        );

        // The replacement thread cannot start either: the prompt stays queued.
        core_notify(
            &mut runtime,
            "agent:error",
            serde_json::json!({ "message": "Codex app-server stopped" }),
        )
        .await;
        let requests = drain_collect();
        let (picker, items) = find_agent_picker(&requests, "Retry Codex");
        assert!(printed_messages(&requests)
            .iter()
            .any(|message| message.contains("prompt is preserved")));
        assert_eq!(
            last_panel_blocks(&requests)
                .iter()
                .filter(|block| block.text == "retry this exact prompt")
                .count(),
            1,
            "the returned prompt is shown once, not again as queued"
        );

        let retry = items
            .iter()
            .find(|item| item.id == "retry")
            .unwrap()
            .clone();
        runtime
            .notify_picker(picker, PickerCallback::Selected(retry))
            .unwrap();
        core_settle(&mut runtime).await;
        assert!(drain_collect()
            .iter()
            .any(|request| matches!(request, PluginRequest::AgentNewSession { .. })));

        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-2" }),
        )
        .await;
        let requests = drain_collect();
        assert_eq!(
            sent_agent_prompts(&requests),
            [(
                "session-2".to_string(),
                "retry this exact prompt".to_string()
            )]
        );
        assert_eq!(
            last_panel_blocks(&requests)
                .iter()
                .filter(|block| block.text == "retry this exact prompt")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn bundled_agent_opens_setup_when_the_adapter_exits_during_lazy_start() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("Agent").await.unwrap();
        let history_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage { request_id, .. } => request_id,
            _ => panic!("expected the agent prompt-history request"),
        };
        runtime
            .resolve_request(history_request_id, serde_json::json!({ "value": [] }))
            .await
            .unwrap();
        let composer = recv_agent_composer().0;
        runtime
            .notify_composer(
                composer,
                ComposerCallback::Submitted("keep this prompt".to_string()),
            )
            .unwrap();
        recv_optimistic_agent_start(
            &mut runtime,
            "keep this prompt",
            serde_json::json!(["keep this prompt"]),
            true,
        )
        .await;

        core_notify(
            &mut runtime,
            "agent:session_lost",
            serde_json::json!({ "message": "Codex app-server stopped" }),
        )
        .await;
        let requests = drain_collect();
        assert!(printed_messages(&requests)
            .iter()
            .any(|message| message.contains("prompt is preserved")));
        find_agent_picker(&requests, "Retry Codex");
        let blocks = last_panel_blocks(&requests);
        assert_eq!(
            blocks
                .iter()
                .filter(|block| block.text == "keep this prompt")
                .count(),
            1,
            "the unsent prompt stays visible exactly once"
        );
        assert!(blocks
            .iter()
            .any(|block| block.text == "Codex app-server stopped"));
        let snapshot = AGENT_CORE.with(|core| core.borrow().pane.snapshot());
        assert!(snapshot.paused, "the prompt waits for an explicit retry");
        assert_eq!(snapshot.queued.len(), 1);

        // Reopening goes to the pane that shows the held prompt and its actions,
        // rather than a floating composer that could submit a second copy.
        runtime.execute_command("Agent").await.unwrap();
        let requests = drain_collect();
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        )));
        assert!(!requests
            .iter()
            .any(|request| matches!(request, PluginRequest::GetPluginStorage { .. })));
    }

    #[tokio::test]
    async fn bundled_agent_ignores_late_events_from_a_replaced_session() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-1" }),
        )
        .await;
        drain_requests();
        // The pane replaces its thread through New, which the core turns into a
        // fresh session start.
        runtime.execute_command("AgentNew").await.unwrap();
        core_settle(&mut runtime).await;
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-2" }),
        )
        .await;
        drain_requests();

        for (event, payload) in [
            (
                "agent:update",
                serde_json::json!({ "session_id": "session-1", "text": "stale output" }),
            ),
            (
                "agent:completed",
                serde_json::json!({ "session_id": "session-1", "stop_reason": "end_turn" }),
            ),
            (
                "agent:cancelled",
                serde_json::json!({ "session_id": "session-1" }),
            ),
            (
                "agent:error",
                serde_json::json!({ "session_id": "session-1", "message": "stale error" }),
            ),
            (
                "agent:permission_requested",
                serde_json::json!({
                    "session_id": "session-1",
                    "request_id": "stale-permission",
                    "options": [{"option_id": "allow", "name": "Allow", "kind": "allow_once"}]
                }),
            ),
        ] {
            core_notify(&mut runtime, event, payload).await;
        }

        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn composer_submission_is_delivered_only_to_the_plugin_that_opened_it() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "owner",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "OpenComposer",
    run = function(ctx)
        ctx.ui.open_agent_composer("Private prompt", 919, "draft", { "recent" })
    end,
}
red.on("composer:submitted:919", function(ctx, prompt) ctx.ui.message("owner:" .. prompt) end)
"#,
            )
            .unwrap();
        runtime
            .load_lua_at(
                "observer",
                "init.lua",
                r#"
local red = require("red")
red.on("composer:submitted:919", function(ctx, prompt) ctx.ui.message("observer:" .. prompt) end)
"#,
            )
            .unwrap();

        runtime.execute_command("OpenComposer").await.unwrap();
        let owner = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenAgentComposer {
                owner,
                title,
                id,
                query,
                history,
            } => {
                assert_eq!(title.as_deref(), Some("Private prompt"));
                assert_eq!(id, 919);
                assert_eq!(query, "draft");
                assert_eq!(history, ["recent"]);
                owner
            }
            _ => panic!("expected agent composer request"),
        };
        assert_eq!(owner, "owner");

        let failures = runtime.notify_plugin_isolated(
            &owner,
            "composer:submitted:919",
            serde_json::json!("private prompt\n  with whitespace  "),
        );

        assert!(failures.is_empty());
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message))
                if message == "owner:private prompt\n  with whitespace  "
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_plugin_bounds_history_preserves_text_and_ignores_picker_events() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("Agent").await.unwrap();
        let history_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "agent");
                assert_eq!(key, "prompt_history");
                request_id
            }
            _ => panic!("expected agent prompt-history request"),
        };
        let expected_history = (0..50)
            .map(|index| format!("  prompt {index}\n    detail {index}  "))
            .collect::<Vec<_>>();
        let mut stored_history = (0..54)
            .map(|index| format!("  prompt {index}\n    detail {index}  "))
            .collect::<Vec<_>>();
        let duplicate = stored_history[0].clone();
        stored_history.insert(1, duplicate);
        stored_history.insert(2, " \n \t ".to_string());
        runtime
            .resolve_request(
                history_request_id,
                serde_json::json!({ "value": stored_history }),
            )
            .await
            .unwrap();
        let (composer, title, query, history) = recv_agent_composer();
        assert_eq!(title.as_deref(), Some("Agent prompt"));
        assert!(query.is_empty());
        assert_eq!(history, expected_history);

        for (event, payload) in [
            ("picker:query:802", serde_json::json!("do not round-trip")),
            (
                "picker:action:802",
                serde_json::json!({ "action": "history_back" }),
            ),
            ("picker:selected:802", serde_json::json!({ "id": "submit" })),
            ("composer:cancelled:802", serde_json::json!({})),
        ] {
            runtime.notify(event, payload).await.unwrap();
            assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        }

        let submitted = expected_history[10].clone();
        runtime
            .notify_composer(composer, ComposerCallback::Submitted(submitted.clone()))
            .unwrap();
        let mut expected_saved = vec![submitted.clone()];
        expected_saved.extend(
            expected_history
                .iter()
                .filter(|entry| entry.as_str() != submitted)
                .take(49)
                .cloned(),
        );
        recv_optimistic_agent_start(
            &mut runtime,
            &submitted,
            serde_json::json!(expected_saved),
            true,
        )
        .await;
    }

    #[tokio::test]
    async fn bundled_agent_plugin_lazily_starts_and_preserves_prompt() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("Agent").await.unwrap();
        let history_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "agent");
                assert_eq!(key, "prompt_history");
                request_id
            }
            _ => panic!("expected agent prompt-history request"),
        };
        runtime
            .resolve_request(history_request_id, serde_json::json!({ "value": [] }))
            .await
            .unwrap();
        let (composer, title, query, history) = recv_agent_composer();
        assert_eq!(title.as_deref(), Some("Agent prompt"));
        assert!(query.is_empty());
        assert!(history.is_empty());

        runtime
            .notify_composer(
                composer,
                ComposerCallback::Submitted("inspect unsaved changes".to_string()),
            )
            .unwrap();
        recv_optimistic_agent_start(
            &mut runtime,
            "inspect unsaved changes",
            serde_json::json!(["inspect unsaved changes"]),
            true,
        )
        .await;

        core_notify(
            &mut runtime,
            "agent:error",
            serde_json::json!({ "message": "Codex login required" }),
        )
        .await;
        let requests = drain_collect();
        let blocks = last_panel_blocks(&requests);
        assert_eq!(
            blocks
                .iter()
                .map(|block| block.text.as_str())
                .collect::<Vec<_>>(),
            ["Codex login required", "inspect unsaved changes"],
            "the error shows above the still-queued prompt"
        );
        assert!(printed_messages(&requests)
            .iter()
            .any(|message| message.contains("prompt is preserved")));
        let (setup_picker, items) = find_agent_picker(&requests, "Retry Codex");
        assert_eq!(
            items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["retry", "logs"]
        );
        assert_eq!(
            items
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            ["Retry the saved prompt", "Open Red logs"]
        );

        runtime
            .notify_picker(setup_picker, PickerCallback::Cancelled)
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::PublishIssue { message, .. })
                if message == "Agent prompt saved · :AgentSendQueued retries it"
        ));

        runtime.execute_command("AgentSendQueued").await.unwrap();
        core_settle(&mut runtime).await;
        assert!(drain_collect()
            .iter()
            .any(|request| matches!(request, PluginRequest::AgentNewSession { .. })));
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-lazy" }),
        )
        .await;
        let requests = drain_collect();
        assert!(printed_messages(&requests).contains(&"Agent session started".to_string()));
        assert_eq!(
            sent_agent_prompts(&requests),
            [(
                "session-lazy".to_string(),
                "inspect unsaved changes".to_string()
            )]
        );
    }

    #[tokio::test]
    async fn bundled_agent_plugin_setup_actions_dispatch_and_cancel_keeps_prompt() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        let (setup_picker, items) = open_agent_setup_picker(&mut runtime).await;
        runtime
            .notify_picker(setup_picker, PickerCallback::Selected(items[0].clone()))
            .unwrap();
        core_settle(&mut runtime).await;
        assert!(drain_collect()
            .iter()
            .any(|request| matches!(request, PluginRequest::AgentNewSession { .. })));

        drain_requests();
        let (setup_picker, items) = open_agent_setup_picker(&mut runtime).await;
        drain_requests();
        runtime
            .notify_picker(setup_picker, PickerCallback::Selected(items[1].clone()))
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::ViewLogs)
        ));

        drain_requests();
        let (setup_picker, _) = open_agent_setup_picker(&mut runtime).await;
        drain_requests();
        runtime
            .notify_picker(setup_picker, PickerCallback::Cancelled)
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::PublishIssue { message, .. })
                if message == "Agent prompt saved · :AgentSendQueued retries it"
        ));
    }

    #[tokio::test]
    async fn bundled_agent_plugin_legacy_start_failure_opens_setup() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime.execute_command("AgentStart").await.unwrap();
        core_settle(&mut runtime).await;
        assert!(drain_collect().iter().any(|request| matches!(
            request,
            PluginRequest::AgentNewSession { cwd } if cwd == Path::new("/workspace")
        )));
        core_notify(
            &mut runtime,
            "agent:session_lost",
            serde_json::json!({
                "session_id": "",
                "prompt": "",
                "message": "Codex live authentication was rejected by workplace policy"
            }),
        )
        .await;
        let requests = drain_collect();
        assert!(last_panel_blocks(&requests).iter().any(|block| {
            block.kind == crate::plugin::TextPanelBlockKind::Error
                && block
                    .text
                    .contains("live authentication was rejected by workplace policy")
        }));
        assert!(printed_messages(&requests).iter().any(|message| {
            message.contains("live authentication was rejected by workplace policy")
                && !message.contains("prompt is preserved")
        }));
        let (_, items) = find_agent_picker(&requests, "Retry Codex");
        assert_eq!(items[0].label, "Retry Codex startup");
        assert_eq!(items[1].label, "Open Red logs");
    }

    #[tokio::test]
    async fn bundled_agent_plugin_restores_markdown_tables_and_blank_lines() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        let markdown = "# Accepted arguments\n\n| Argument | Meaning |\n|---|---|\n| `--root` | Set the root |\n\nTrailing paragraph.";
        core_notify(&mut runtime, "agent:transcript_restored", serde_json::json!({
                    "transcript": format!(
                        "You: list the arguments\nAgent: {markdown}\nActivity: Worked for 13s\nSystem: Agent stopped: end_turn\n"
                    )
                })).await;

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateTextPanel { id, blocks } => {
                assert_eq!(id, "agent-conversation");
                assert_eq!(blocks.len(), 3);
                assert_eq!(blocks[0].kind, crate::plugin::TextPanelBlockKind::User);
                assert_eq!(blocks[0].text, "list the arguments");
                assert_eq!(blocks[1].kind, crate::plugin::TextPanelBlockKind::Agent);
                assert_eq!(
                    blocks[1].format,
                    crate::plugin::TextPanelBlockFormat::Markdown
                );
                assert_eq!(blocks[1].text, markdown);
                assert_eq!(blocks[2].kind, crate::plugin::TextPanelBlockKind::Activity);
                assert_eq!(blocks[2].text, "Worked for 13s");
            }
            _ => panic!("expected restored text panel update"),
        }
    }

    #[tokio::test]
    async fn bundled_agent_plugin_recreates_only_a_visible_restored_pane() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        runtime
            .notify(
                "editor:panes_restore",
                serde_json::json!({
                    "panels": [{ "id": "agent-conversation", "visible": false }]
                }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .notify(
                "editor:panes_restore",
                serde_json::json!({
                    "panels": [{ "id": "agent-conversation", "visible": true }]
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { id, .. } if id == "agent-conversation"
        ));
        resolve_prompt_history(&mut runtime, serde_json::json!([])).await;
        expect_agent_model_header();
        let _ = expect_default_model_request();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, .. } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelComposerHistory { id, history }
                if id == "agent-conversation" && history.is_empty()
        ));
    }

    #[tokio::test]
    async fn bundled_agent_plugin_restores_a_truncated_leading_response_as_markdown() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        let truncated_response = concat!(
            "nd raylib. This keeps the program small.\n\n",
            "### 2. Application entry point\n\n",
            "All behavior is implemented inside `main()`."
        );
        core_notify(
            &mut runtime,
            "agent:transcript_restored",
            serde_json::json!({
                "transcript": format!(
                    "{truncated_response}\nYou: review it again\nAgent: # Updated review\n"
                )
            }),
        )
        .await;

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateTextPanel { id, blocks } => {
                assert_eq!(id, "agent-conversation");
                assert_eq!(blocks.len(), 3);
                assert_eq!(blocks[0].kind, crate::plugin::TextPanelBlockKind::Agent);
                assert_eq!(
                    blocks[0].format,
                    crate::plugin::TextPanelBlockFormat::Markdown
                );
                assert_eq!(blocks[0].text, truncated_response);
                assert_eq!(blocks[1].kind, crate::plugin::TextPanelBlockKind::User);
                assert_eq!(blocks[1].text, "review it again");
                assert_eq!(blocks[2].kind, crate::plugin::TextPanelBlockKind::Agent);
                assert_eq!(
                    blocks[2].format,
                    crate::plugin::TextPanelBlockFormat::Markdown
                );
            }
            _ => panic!("expected restored text panel update"),
        }
    }

    #[tokio::test]
    async fn bundled_agent_plugin_restores_every_turn_in_a_multi_turn_transcript() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        core_notify(
            &mut runtime,
            "agent:transcript_restored",
            serde_json::json!({
                "transcript": concat!(
                    "You: first question\n",
                    "Agent: first answer\n",
                    "You: second question\n",
                    "Agent: second answer\n",
                    "You: third question\n",
                    "Agent: third answer\n",
                    "You: fourth question\n",
                    "Agent: fourth answer\n",
                )
            }),
        )
        .await;

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateTextPanel { id, blocks } => {
                assert_eq!(id, "agent-conversation");
                assert_eq!(blocks.len(), 8);
                assert_eq!(blocks[0].text, "first question");
                assert_eq!(blocks[1].text, "first answer");
                assert_eq!(blocks[6].text, "fourth question");
                assert_eq!(blocks[7].text, "fourth answer");
            }
            _ => panic!("expected restored text panel update"),
        }
        // The core marks a recap as pending; its snapshot re-renders the same view.
        drain_requests();

        runtime.execute_command("Agent").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { id, .. } if id == "agent-conversation"
        ));
        resolve_prompt_history(&mut runtime, serde_json::json!([])).await;
        expect_agent_model_header();
        let _ = expect_default_model_request();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateTextPanel { id, blocks }
                if id == "agent-conversation"
                    && blocks.len() == 8
                    && blocks[7].text == "fourth answer"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelComposerState {
                id,
                enabled: true,
                status: Some(status),
            } if id == "agent-conversation" && status.contains("Archived conversation")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::FocusTextPanelComposer { id } if id == "agent-conversation"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelComposerHistory { id, history }
                if id == "agent-conversation" && history.is_empty()
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_plugin_prefers_session_id_over_thread_id_on_restore() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        core_notify(&mut runtime, "agent:conversation_restore_pending", serde_json::json!({
                    "session_id": "neutral-id",
                    "thread_id": "legacy-id",
                    "cwd": "/workspace",
                    "items": [
                        {"id": "user-1", "turn_id": "turn-1", "role": "user", "text": "Earlier question"}
                    ]
                })).await;
        let mut resumed = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::AgentResumeSession { session_id, .. } = request {
                resumed = Some(session_id);
            }
        }
        assert_eq!(resumed.as_deref(), Some("neutral-id"));
        core_notify(
            &mut runtime,
            "agent:session_restored",
            serde_json::json!({
                "session_id": "neutral-id", "cwd": "/workspace",
                "items": [{"role":"user", "text":"Earlier question"}],
            }),
        )
        .await;
        assert_eq!(runtime.lua_state("agent")["session_id"], "neutral-id");
        drain_requests();
    }

    #[tokio::test]
    async fn bundled_agent_plugin_reads_neutral_activity_fields_without_session_update() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({ "session_id": "session-neutral" }),
        )
        .await;
        drain_requests();
        let state = |runtime: &Runtime| runtime.lua_state("agent");

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-neutral",
                "update": {
                    "activity": "tool", "phase": "started",
                    "tool_call_id": "tool-1", "title": "Reading a.rs", "status": "in_progress",
                },
            }),
        )
        .await;
        let current = state(&runtime);
        assert_eq!(current["activity_rows"][0]["title"], "Reading a.rs");
        assert_eq!(current["activity_rows"][0]["status"], "in_progress");
        drain_requests();

        core_notify(
            &mut runtime,
            "agent:activity",
            serde_json::json!({
                "session_id": "session-neutral",
                "update": {
                    "activity": "tool", "phase": "finished",
                    "tool_call_id": "tool-1", "status": "completed",
                },
            }),
        )
        .await;
        assert_eq!(state(&runtime)["activity_rows"][0]["status"], "completed");
    }

    #[tokio::test]
    async fn bundled_agent_plugin_restores_the_bound_codex_thread_and_keeps_input_open() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();

        core_notify(&mut runtime, "agent:conversation_restore_pending", serde_json::json!({
                    "thread_id": "thread-restored",
                    "cwd": "/workspace",
                    "items": [
                        {"id": "user-1", "turn_id": "turn-1", "role": "user", "text": "Earlier question"},
                        {"id": "agent-1", "turn_id": "turn-1", "role": "agent", "text": "Earlier answer"}
                    ]
                })).await;

        let mut saw_reconnecting_composer = false;
        let mut saw_resume = false;
        let mut saw_cached_transcript = false;
        let mut history_request_id = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::UpdateTextPanel { blocks, .. } => {
                    saw_cached_transcript = blocks.len() == 2
                        && blocks[0].text == "Earlier question"
                        && blocks[1].text == "Earlier answer";
                }
                // A message typed while Codex reconnects is sent once it is back.
                PluginRequest::SetTextPanelComposerState {
                    enabled: true,
                    status: Some(status),
                    ..
                } if status.contains("Reconnecting") => {
                    saw_reconnecting_composer = true;
                }
                PluginRequest::AgentResumeSession { cwd, session_id } => {
                    saw_resume = cwd == Path::new("/workspace") && session_id == "thread-restored";
                }
                PluginRequest::GetPluginStorage {
                    plugin,
                    key,
                    request_id,
                } => {
                    assert_eq!(plugin, "agent");
                    assert_eq!(key, "prompt_history");
                    history_request_id = Some(request_id);
                }
                _ => {}
            }
        }
        assert!(saw_cached_transcript);
        assert!(saw_reconnecting_composer);
        assert!(saw_resume);
        runtime
            .resolve_request(
                history_request_id.expect("prompt-history request"),
                serde_json::json!({ "value": ["restored prompt"] }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SetTextPanelComposerHistory { id, history }
                if id == "agent-conversation" && history == ["restored prompt"]
        ));

        core_notify(&mut runtime, "agent:session_restored", serde_json::json!({
                    "thread_id": "thread-restored",
                    "cwd": "/workspace",
                    "items": [
                        {"id": "native-user", "turn_id": "native-turn", "role": "user", "text": "Earlier question"},
                        {"id": "native-agent", "turn_id": "native-turn", "role": "agent", "text": "Earlier answer"}
                    ]
                })).await;

        let mut saw_enabled_composer = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if matches!(
                request,
                PluginRequest::SetTextPanelComposerState { enabled: true, .. }
            ) {
                saw_enabled_composer = true;
            }
        }
        assert!(saw_enabled_composer);

        // A thread chosen in the session picker replaces the transcript shown,
        // and announces its model before the pane state names it.
        runtime
            .notify(
                "agent:session_restored",
                serde_json::json!({"thread_id": "thread-picked", "cwd": "/workspace", "items": [
                    {"id": "picked-user", "turn_id": "picked-turn", "role": "user", "text": "Picked question"},
                    {"id": "picked-agent", "turn_id": "picked-turn", "role": "agent", "text": "Picked answer"}
                ]}),
            )
            .await
            .unwrap();
        let mut saw_picked_transcript = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateTextPanel { blocks, .. } = request {
                saw_picked_transcript |= blocks.iter().any(|block| block.text == "Picked answer");
            }
        }
        assert!(saw_picked_transcript);
        runtime
            .notify(
                "agent:model_changed",
                serde_json::json!({
                    "session_id": "thread-picked",
                    "model_info": {"model": "picked-model", "effort": "high"}
                }),
            )
            .await
            .unwrap();
        let mut header = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::SetTextPanelHeaderDetail {
                detail: Some(detail),
                ..
            } = request
            {
                header = Some(detail.text);
            }
        }
        assert_eq!(header.as_deref(), Some("picked-model"));
    }

    fn expect_default_model_request() -> RequestId {
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentModelRequest {
                request_id,
                request: crate::agent_backend::types::ModelQuery::ReadDefault { cwd },
            } => {
                assert_eq!(cwd, crate::utils::get_workspace_path());
                request_id
            }
            _ => panic!("expected read-only default model request"),
        }
    }

    async fn open_for_default_model(runtime: &mut Runtime) -> RequestId {
        runtime.execute_command("AgentOpen").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { .. }
        ));
        let history_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "agent");
                assert_eq!(key, "prompt_history");
                request_id
            }
            _ => panic!("expected prompt-history request"),
        };
        runtime
            .resolve_request(history_request_id, serde_json::json!({ "value": [] }))
            .await
            .unwrap();
        let catalog_request = expect_agent_model_header();
        let request_id = expect_default_model_request();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(matches!(
                request,
                PluginRequest::UpdateTextPanel { .. }
                    | PluginRequest::SetPanelVisible { .. }
                    | PluginRequest::FocusTextPanelComposer { .. }
                    | PluginRequest::SetTextPanelComposerHistory { .. }
            ));
        }
        runtime
            .resolve_request(catalog_request, test_model_catalog())
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        request_id
    }

    #[tokio::test]
    async fn bundled_agent_default_model_preview_is_read_only_and_thread_settings_win() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let request_id = open_for_default_model(&mut runtime).await;
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({"error":"","model_info":{"model":"configured","effort":"high"}}),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetTextPanelHeaderDetail {
                detail: Some(detail),
                ..
            } => {
                assert_eq!(
                    (detail.text.as_str(), detail.secondary.as_str()),
                    ("configured", "high")
                );
            }
            _ => panic!("preview must only update the header"),
        }
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime.execute_command("AgentClose").await.unwrap();
        drain_requests();
        runtime.execute_command("AgentOpen").await.unwrap();
        let late = expect_default_model_request();
        drain_requests();
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"thread"}),
        )
        .await;
        core_notify(&mut runtime, "agent:model_changed", serde_json::json!({"session_id":"thread","model_info":{"model":"confirmed","effort":"low"}})).await;
        assert_eq!(take_model_header().unwrap().text, "confirmed");
        runtime.resolve_request(late, serde_json::json!({"error":"","model_info":{"model":"stale-default","effort":"high"}})).await.unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_default_model_preview_does_not_replace_an_explicit_choice() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let default_request = open_for_default_model(&mut runtime).await;
        let (picker, items, _) = open_test_model_picker(&mut runtime).await;
        runtime
            .notify_picker(picker, PickerCallback::Selected(items[1].clone()))
            .unwrap();
        let (effort_picker, efforts, _) = recv_model_picker();
        runtime
            .notify_picker(effort_picker, PickerCallback::Selected(efforts[0].clone()))
            .unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentModelRequest {
                request_id,
                request: crate::agent_backend::types::ModelQuery::Set { session_id, .. },
            } => {
                assert!(session_id.is_empty());
                request_id
            }
            _ => panic!("expected pre-session selection"),
        };
        runtime
            .resolve_request(request_id, serde_json::json!({"accepted":true,"error":""}))
            .await
            .unwrap();
        let header = take_model_header().unwrap();
        assert_eq!(
            (header.text.as_str(), header.secondary.as_str()),
            ("second", "low")
        );
        runtime
            .resolve_request(
                default_request,
                serde_json::json!({"error":"","model_info":{"model":"first","effort":"high"}}),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_default_model_lookup_failure_is_quiet_and_retries_on_reopen() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let request_id = open_for_default_model(&mut runtime).await;
        runtime
            .resolve_request(request_id, serde_json::json!({"error":"unavailable"}))
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime.execute_command("AgentClose").await.unwrap();
        drain_requests();
        runtime.execute_command("AgentOpen").await.unwrap();
        let retry = expect_default_model_request();
        drain_requests();
        runtime
            .resolve_request(
                retry,
                serde_json::json!({"error":"","model_info":{"model":"recovered"}}),
            )
            .await
            .unwrap();
        assert_eq!(take_model_header().unwrap().text, "recovered");
    }

    fn recv_model_picker() -> (PickerHandle, Vec<PickerItem>, crate::ui::PickerOptions) {
        loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::OpenCallbackPicker {
                    handle,
                    items,
                    options,
                    ..
                } => return (handle, items, options),
                PluginRequest::Action(Action::Print(_)) => {}
                _ => panic!("expected model picker"),
            }
        }
    }

    fn take_model_header() -> Option<crate::plugin::TextPanelHeaderDetail> {
        let mut latest = None;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::SetTextPanelHeaderDetail { detail, .. } = request {
                latest = detail;
            }
        }
        latest
    }

    fn expect_model_catalog_request() -> RequestId {
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentModelRequest {
                request_id,
                request: crate::agent_backend::types::ModelQuery::List,
            } => request_id,
            _ => panic!("expected model catalog request"),
        }
    }

    fn test_model_catalog() -> serde_json::Value {
        serde_json::json!({"error":"", "models":[
            {"model":"first","displayName":"First","isDefault":true,"defaultReasoningEffort":"high","supportedReasoningEfforts":[{"reasoningEffort":"high","description":"More reasoning"}]},
            {"model":"second","displayName":"Second","defaultReasoningEffort":"low","supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Less reasoning"}]}
        ]})
    }

    fn recv_loaded_model_picker(handle: PickerHandle) -> (Vec<PickerItem>, String) {
        assert!(matches!(ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get()));
        let items = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } if id == handle.get() => items,
            _ => panic!("expected in-place model catalog update"),
        };
        let selection = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerSelection { id, selection } if id == handle.get() => {
                selection
            }
            _ => panic!("expected current model selection"),
        };
        assert!(matches!(ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status: Some(status) }
                if id == handle.get() && status == "This conversation only"));
        (items, selection)
    }

    async fn open_test_model_picker(
        runtime: &mut Runtime,
    ) -> (PickerHandle, Vec<PickerItem>, crate::ui::PickerOptions) {
        runtime.execute_command("AgentModel").await.unwrap();
        let (handle, items, mut options) = recv_model_picker();
        if !options.busy {
            return (handle, items, options);
        }
        assert!(items.is_empty());
        let request_id = expect_model_catalog_request();
        runtime
            .resolve_request(request_id, test_model_catalog())
            .await
            .unwrap();
        let (items, selection) = recv_loaded_model_picker(handle);
        options.busy = false;
        options.initial_selection = Some(selection);
        (handle, items, options)
    }

    async fn open_unprimed_agent(runtime: &mut Runtime) -> RequestId {
        runtime.execute_command("AgentOpen").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateTextPanel { .. }
        ));
        resolve_prompt_history(runtime, serde_json::json!([])).await;
        let catalog = expect_agent_model_header();
        let _ = expect_default_model_request();
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            assert!(matches!(
                request,
                PluginRequest::UpdateTextPanel { .. }
                    | PluginRequest::SetPanelVisible { .. }
                    | PluginRequest::FocusTextPanelComposer { .. }
                    | PluginRequest::SetTextPanelComposerHistory { .. }
            ));
        }
        catalog
    }

    #[tokio::test]
    async fn bundled_agent_model_catalog_prefetch_populates_the_open_spinner_once() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let catalog = open_unprimed_agent(&mut runtime).await;
        runtime.execute_command("AgentModel").await.unwrap();
        let (handle, items, options) = recv_model_picker();
        assert!(items.is_empty());
        assert!(options.busy);
        assert_eq!(options.status.as_deref(), Some("Loading models…"));
        assert!(
            ACTION_DISPATCHER.try_recv_request().is_none(),
            "reuse the in-flight preload"
        );
        runtime
            .resolve_request(catalog, test_model_catalog())
            .await
            .unwrap();
        let (items, selection) = recv_loaded_model_picker(handle);
        assert_eq!(selection, "first");
        assert_eq!(items.len(), 2);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();
        let (_, cached, options) = open_test_model_picker(&mut runtime).await;
        assert!(!options.busy);
        assert_eq!(cached, items);
        assert!(
            ACTION_DISPATCHER.try_recv_request().is_none(),
            "cached opens must not fetch again"
        );
    }

    #[tokio::test]
    async fn bundled_agent_model_catalog_failure_retries_and_cancelled_load_stays_closed() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let catalog = open_unprimed_agent(&mut runtime).await;
        runtime
            .resolve_request(catalog, serde_json::json!({"error":"offline"}))
            .await
            .unwrap();
        assert!(
            ACTION_DISPATCHER.try_recv_request().is_none(),
            "preload errors are quiet"
        );
        runtime.execute_command("AgentModel").await.unwrap();
        let (handle, _, options) = recv_model_picker();
        assert!(options.busy);
        let retry = expect_model_catalog_request();
        runtime
            .resolve_request(retry, serde_json::json!({"error":"still offline"}))
            .await
            .unwrap();
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get())
        );
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::UpdatePickerStatus { id, status: Some(status) } if id == handle.get() && status.contains("still offline"))
        );
        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();
        runtime.execute_command("AgentModel").await.unwrap();
        let (cancelled, _, options) = recv_model_picker();
        assert!(options.busy);
        let retry = expect_model_catalog_request();
        runtime
            .notify_picker(cancelled, PickerCallback::Cancelled)
            .unwrap();
        runtime
            .resolve_request(retry, test_model_catalog())
            .await
            .unwrap();
        assert!(
            ACTION_DISPATCHER.try_recv_request().is_none(),
            "late results must not reopen a cancelled picker"
        );
        let (_, items, options) = open_test_model_picker(&mut runtime).await;
        assert_eq!(items.len(), 2);
        assert!(!options.busy);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_model_catalog_ignores_invalidated_and_foreign_session_results() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let old = open_unprimed_agent(&mut runtime).await;
        core_notify(&mut runtime, "agent:backend_ready", serde_json::json!({})).await;
        let fresh = expect_model_catalog_request();
        runtime
            .resolve_request(old, test_model_catalog())
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime.execute_command("AgentModel").await.unwrap();
        let (handle, items, options) = recv_model_picker();
        assert!(items.is_empty() && options.busy);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"new-thread"}),
        )
        .await;
        drain_requests();
        runtime
            .resolve_request(fresh, test_model_catalog())
            .await
            .unwrap();
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::ClosePicker { id } if id == handle.get())
        );
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        let (_, items, options) = open_test_model_picker(&mut runtime).await;
        assert_eq!(items.len(), 2);
        assert!(!options.busy);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn bundled_agent_model_picker_preserves_running_model_and_waits_for_acceptance() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let _ = open_for_default_model(&mut runtime).await;
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"thread-1"}),
        )
        .await;
        drain_requests();
        core_notify(&mut runtime, "agent:model_changed", serde_json::json!({"session_id":"thread-1","model_info":{"model":"first","effort":"high"}})).await;
        assert_eq!(take_model_header().unwrap().text, "first");
        core_notify(
            &mut runtime,
            "agent:turn_started",
            serde_json::json!({"session_id":"thread-1"}),
        )
        .await;
        drain_requests();

        let (picker, items, options) = open_test_model_picker(&mut runtime).await;
        assert_eq!(options.initial_selection.as_deref(), Some("first"));
        assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
        assert_eq!(items[0].icon, Some(crate::ui::PickerIcon::Text("✓".into())));
        assert_eq!(
            items[1].icon,
            Some(crate::ui::PickerIcon::Text(String::new()))
        );
        assert!(items.iter().all(|item| item.annotation.is_none()));
        runtime
            .notify_picker(picker, PickerCallback::Selected(items[1].clone()))
            .unwrap();
        let (effort_picker, efforts, options) = recv_model_picker();
        assert_eq!(options.initial_selection.as_deref(), Some("low"));
        assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
        runtime
            .notify_picker(effort_picker, PickerCallback::Cancelled)
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        let (picker, items, _) = open_test_model_picker(&mut runtime).await;
        runtime
            .notify_picker(picker, PickerCallback::Selected(items[1].clone()))
            .unwrap();
        let (effort_picker, _, _) = recv_model_picker();
        runtime
            .notify_picker(effort_picker, PickerCallback::Selected(efforts[0].clone()))
            .unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentModelRequest {
                request_id,
                request:
                    crate::agent_backend::types::ModelQuery::Set {
                        session_id,
                        selection,
                    },
            } => {
                assert_eq!(session_id, "thread-1");
                assert_eq!(selection.model, "second");
                assert_eq!(selection.effort.as_deref(), Some("low"));
                request_id
            }
            _ => panic!("expected conversation-scoped model selection"),
        };
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime
            .resolve_request(request_id, serde_json::json!({"accepted":true,"error":""}))
            .await
            .unwrap();
        let pending = take_model_header().unwrap();
        assert_eq!(pending.text, "first");
        assert_eq!(pending.secondary, "Next: second · low");
        core_notify(
            &mut runtime,
            "agent:model_changed",
            serde_json::json!({"session_id":"foreign","model_info":{"model":"wrong"}}),
        )
        .await;
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        core_notify(&mut runtime, "agent:model_changed", serde_json::json!({"session_id":"thread-1","model_info":{"model":"second","effort":"low"}})).await;
        assert!(
            take_model_header().is_none(),
            "running header already describes the same next model"
        );
        core_notify(
            &mut runtime,
            "agent:completed",
            serde_json::json!({"session_id":"thread-1","stop_reason":"completed"}),
        )
        .await;
        let finished = take_model_header().unwrap();
        assert_eq!(
            (finished.text.as_str(), finished.secondary.as_str()),
            ("second", "low")
        );
    }

    #[tokio::test]
    async fn bundled_agent_model_picker_rejects_stale_results_and_keeps_failed_selection() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        let _ = open_for_default_model(&mut runtime).await;
        let (picker, items, _) = open_test_model_picker(&mut runtime).await;
        runtime
            .notify_picker(picker, PickerCallback::Selected(items[0].clone()))
            .unwrap();
        let (effort_picker, efforts, _) = recv_model_picker();
        runtime
            .notify_picker(effort_picker, PickerCallback::Selected(efforts[0].clone()))
            .unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentModelRequest {
                request_id,
                request: crate::agent_backend::types::ModelQuery::Set { session_id, .. },
            } => {
                assert!(session_id.is_empty());
                request_id
            }
            _ => panic!("expected pre-session selection"),
        };
        runtime
            .resolve_request(request_id, serde_json::json!({"error":"not allowed"}))
            .await
            .unwrap();
        assert!(take_model_header().is_none());
        let (picker, items, _) = open_test_model_picker(&mut runtime).await;
        core_notify(
            &mut runtime,
            "agent:session_created",
            serde_json::json!({"session_id":"new-thread"}),
        )
        .await;
        drain_requests();
        runtime
            .notify_picker(picker, PickerCallback::Selected(items[0].clone()))
            .unwrap();
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::Action(Action::Print(message)) if message.contains("conversation changed"))
        );
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn pinned_example_plugin_typechecks_and_activates() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_plugin_at(
                "example",
                "examples/example-plugin/index.lua",
                include_str!("../../examples/example-plugin/index.lua"),
            )
            .await
            .unwrap();
        runtime.execute_command("ExampleCommand").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message))
                if message == "Hello from the example Lua plugin!"
        ));
    }

    #[test]
    fn plugin_source_validation_keeps_host_api_and_semantic_diagnostics() {
        let host_error = validate_plugin_source(
            "invalid-api",
            "plugins/invalid-api.hk",
            r#"pub fn activate() { red::execute("RemovedAction"); }"#,
        )
        .unwrap_err()
        .to_string();
        assert!(host_error.contains("HUSK-A0001"));
        assert!(host_error.contains("RemovedAction"));

        let semantic_error = validate_plugin_source(
            "invalid-type",
            "plugins/invalid-type.hk",
            r#"pub fn activate() { missing_name(); }"#,
        )
        .unwrap_err()
        .to_string();
        assert!(semantic_error.contains("HUSK-T0001"));
        assert!(semantic_error.contains("invalid-type"));

        let parse_error = validate_plugin_source(
            "invalid-parse",
            "plugins/invalid-parse.hk",
            "fn activate( {",
        )
        .unwrap_err()
        .to_string();
        assert!(parse_error.contains("HUSK-P0001"));
        assert!(parse_error.contains("plugins/invalid-parse.hk:1:"));
    }

    #[tokio::test]
    async fn transactional_reload_uses_explicit_state_migration_hooks() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "stateful",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx) ctx.state.value = "preserved" end)
red.lifecycle("state_export", function(ctx) return ctx.state.value end)
"#,
            )
            .unwrap();
        runtime
            .load_lua_at(
                "stateful",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("state_import", function(ctx, saved) ctx.state.value = saved end)
red.command {
    name = "Migrated",
    run = function(ctx) ctx.ui.message(ctx.state.value or "missing") end,
}
"#,
            )
            .unwrap();

        runtime.execute_command("Migrated").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "preserved"
        ));
    }

    #[tokio::test]
    async fn teardown_and_replacement_have_distinct_callback_ids() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "reload",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("deactivate", function(ctx) ctx.config.read("cwd", function() end) end)
"#,
            )
            .unwrap();
        runtime
            .load_lua_at(
                "reload",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.config.read("cwd", function() ctx.ui.message("new generation") end)
end)
"#,
            )
            .unwrap();
        let next = || match ACTION_DISPATCHER.try_recv_request().unwrap() {
            PluginRequest::GetConfig { request_id, .. } => request_id,
            _ => panic!("expected configuration request"),
        };
        let (old, new) = (next(), next());
        assert_ne!(old, new);
        assert!(!runtime
            .resolve_request(old, serde_json::Value::Null)
            .await
            .unwrap());
        assert!(runtime
            .resolve_request(new, serde_json::Value::Null)
            .await
            .unwrap());
        assert!(
            matches!(ACTION_DISPATCHER.try_recv_request(),Some(PluginRequest::Action(Action::Print(s))) if s=="new generation")
        );
    }

    #[tokio::test]
    async fn successful_reload_commits_old_teardown_before_replacement_activation_and_import() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "reload-order",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx) ctx.state.value = "preserved" end)
red.lifecycle("state_export", function(ctx) return ctx.state.value end)
red.lifecycle("deactivate", function(ctx) ctx.ui.close_panel("shared-panel") end)
"#,
            )
            .unwrap();

        runtime
            .load_lua_at(
                "reload-order",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.ui.create_panel("shared-panel", { side = "right", width = 32, title = "Replacement" })
end)
red.lifecycle("state_import", function(ctx, saved) ctx.ui.message("import:" .. saved) end)
"#,
            )
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::ClosePanel { id } if id == "shared-panel"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreatePanel { id, config }
                if id == "shared-panel" && config.title.as_deref() == Some("Replacement")
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "import:preserved"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn failed_teardown_does_not_block_the_replacement() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "reload-teardown-error",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx) ctx.state.value = "stable" end)
red.command { name = "Stable", run = function(ctx) ctx.ui.message(ctx.state.value) end }
red.lifecycle("deactivate", function() error("plugin failed") end)
"#,
            )
            .unwrap();

        runtime
            .load_lua_at(
                "reload-teardown-error",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Replaced", run = function(ctx) ctx.ui.message("replaced") end }
"#,
            )
            .unwrap();

        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert_eq!(runtime.command_plugin("Stable"), None);
        runtime.execute_command("Replaced").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "replaced"
        ));
    }

    #[tokio::test]
    async fn failed_export_discards_staged_effects_and_keeps_live_plugin_state() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "reload-export-error",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx) ctx.state.value = "stable" end)
red.command { name = "Stable", run = function(ctx) ctx.ui.message(ctx.state.value) end }
red.lifecycle("state_export", function(ctx)
    ctx.ui.close_panel("shared-panel")
    error("plugin failed")
end)
"#,
            )
            .unwrap();

        let error = runtime
            .load_lua_at("reload-export-error", "init.lua", "")
            .unwrap_err()
            .to_string();

        assert!(error.contains("plugin failed"));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime.execute_command("Stable").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "stable"
        ));
    }

    #[tokio::test]
    async fn failed_initial_activation_discards_all_staged_host_effects() {
        drain_requests();
        let mut runtime = Runtime::new();
        let timeout_count = runtime.pending_timeout_count();

        let error = runtime
            .load_lua_at(
                "initial-activation-error",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Leaked", run = function(ctx)  end }
red.lifecycle("activate", function(ctx)
    ctx.ui.message("must not leak")
    ctx.config.read("cwd", function() end)
    ctx.time.set_timeout(0)
    error("plugin failed")
end)
"#,
            )
            .unwrap_err()
            .to_string();

        assert!(error.contains("plugin failed"));
        assert_eq!(runtime.command_plugin("Leaked"), None);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert_eq!(runtime.pending_timeout_count(), timeout_count);
    }

    #[tokio::test]
    async fn failed_reload_discards_staged_host_effects_and_keeps_previous_command() {
        drain_requests();
        let mut runtime = Runtime::new();
        let timeout_count = runtime.pending_timeout_count();
        runtime
            .load_lua_at(
                "transactional",
                "init.lua",
                r#"
local red = require("red")
red.command { name = "Stable", run = function(ctx) ctx.ui.message("stable") end }
"#,
            )
            .unwrap();

        let error = runtime
            .load_lua_at(
                "transactional",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.ui.message("must not leak")
    ctx.config.read("cwd", function() end)
    ctx.time.set_timeout(0)
    error("plugin failed")
end)
"#,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("plugin failed"));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert_eq!(runtime.pending_timeout_count(), timeout_count);

        runtime.execute_command("Stable").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "stable"
        ));
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn failed_reload_cannot_kill_the_live_plugins_process() {
        drain_requests();
        let mut runtime = Runtime::new_with_permissions(HashMap::from([(
            "transactional-process".to_string(),
            PluginPermissions {
                process: vec!["/bin/sleep".to_string()],
                ..PluginPermissions::default()
            },
        )]));
        runtime
            .load_lua_at(
                "transactional-process",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "Start",
    run = function(ctx)
        ctx.state.process = ctx.process.spawn { command = "/bin/sleep", args = { "30" } }
    end,
}
"#,
            )
            .unwrap();
        runtime.execute_command("Start").await.unwrap();
        assert_eq!(
            runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("transactional-process"),
            1
        );

        let error = runtime
            .load_lua_at(
                "transactional-process",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function() error("plugin failed") end)
"#,
            )
            .unwrap_err()
            .to_string();

        assert!(error.contains("plugin failed"));
        assert_eq!(
            runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("transactional-process"),
            1
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn unloading_a_failing_plugin_teardown_closes_its_session_and_kills_its_process() {
        drain_requests();
        let mut runtime = Runtime::new_with_permissions(HashMap::from([(
            "quarantined-process".to_string(),
            PluginPermissions {
                process: vec!["/bin/sleep".to_string()],
                ..PluginPermissions::default()
            },
        )]));
        runtime
            .load_lua_at(
                "quarantined-process",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "Start",
    run = function(ctx)
        ctx.state.process = ctx.process.spawn { command = "/bin/sleep", args = { "30" } }
    end,
}
red.lifecycle("deactivate", function(ctx)
    ctx.agent.close_session("session-1")
    error("plugin failed")
end)
"#,
            )
            .unwrap();
        runtime.execute_command("Start").await.unwrap();
        assert_eq!(
            runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("quarantined-process"),
            1
        );

        let error = runtime
            .unload_plugin("quarantined-process")
            .unwrap_err()
            .to_string();

        assert!(error.contains("plugin failed"));
        assert_eq!(runtime.command_plugin("Start"), None);
        assert_eq!(
            runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("quarantined-process"),
            0
        );
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::AgentCloseSession { session_id } if session_id == "session-1"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn plugins_can_request_correlated_buffer_text() {
        drain_requests();

        let source = r#"
local red = require("red")
red.command { name = "Read", run = function(ctx) ctx.buffers.text(2, 7) end }
"#;
        let mut runtime = Runtime::new();

        runtime.load_lua_at("test", "init.lua", source).unwrap();
        runtime.execute_command("Read").await.unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetBufferText {
                request_id,
                start_line,
                end_line,
            } => {
                assert!(request_id.get() > 0);
                assert_eq!(start_line, Some(2));
                assert_eq!(end_line, Some(7));
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn installed_native_husk_picker_survives_failed_reloads() {
        use crate::plugin::{package::PluginPackageManager, PluginRegistry, PluginStatus};
        use std::fs;
        async fn request(runtime: &mut Runtime) -> RequestId {
            runtime.execute_command("HuskBuffers").await.unwrap();
            let Some(PluginRequest::EditorInfo(id)) = runtime.try_recv_request() else {
                panic!("expected editor info request")
            };
            id
        }
        async fn picker(runtime: &mut Runtime) -> (PickerHandle, PickerItem) {
            let id = request(runtime).await;
            assert!(runtime
                .resolve_request(id, json!({"buffers":[{"id":42, "name":"main.rs"}]}))
                .await
                .unwrap());
            let Some(PluginRequest::OpenCallbackPicker {
                handle, mut items, ..
            }) = runtime.try_recv_request()
            else {
                panic!("expected a picker")
            };
            let item = items.pop().unwrap();
            assert_eq!(item.label, "main.rs");
            (handle, item)
        }

        drain_requests();
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("buffers.hk");
        let policy = crate::assets::script_manifest(&script);
        let source = include_str!("../../examples/husk-plugin/buffers.hk");
        let manifest = include_str!("../../examples/husk-plugin/buffers.red-plugin.toml");
        fs::write(&script, source).unwrap();
        fs::write(&policy, manifest).unwrap();
        let manager = PluginPackageManager::new(directory.path().join("config"));
        manager.install_path(&script).await.unwrap();
        let (id, path) = manager.enabled_script_plugins().unwrap().pop().unwrap();
        let mut registry = PluginRegistry::new();
        registry.add(id.as_str(), path.to_str().unwrap());
        let mut runtime = Runtime::new();
        registry.initialize(&mut runtime).await.unwrap();
        let (handle, item) = picker(&mut runtime).await;
        fs::write(&policy, manifest.replace("\"native\"", "\"typo\"")).unwrap();
        registry.reload(&mut runtime).await.unwrap();
        assert!(matches!(
            registry.statuses().get(id.as_str()),
            Some(PluginStatus::ActiveWithReloadError { .. })
        ));
        fs::write(&policy, manifest).unwrap();
        fs::write(
            &script,
            format!("{source}\nfn invalid() {{ red::trim(7); }}"),
        )
        .unwrap();
        registry.reload(&mut runtime).await.unwrap();
        assert!(matches!(
            registry.statuses().get(id.as_str()),
            Some(PluginStatus::ActiveWithReloadError { .. })
        ));
        assert!(runtime
            .notify_picker(handle, PickerCallback::Selected(item))
            .unwrap());
        assert!(matches!(
            runtime.try_recv_request(),
            Some(PluginRequest::Action(Action::OpenBufferById(42)))
        ));

        let pending = request(&mut runtime).await;
        fs::write(&script, source).unwrap();
        runtime.set_typecheck_enabled(false);
        registry.reload(&mut runtime).await.unwrap();
        assert_eq!(
            registry.statuses().get(id.as_str()),
            Some(&PluginStatus::Active)
        );
        assert!(!runtime
            .resolve_request(pending, json!({"buffers":[]}))
            .await
            .unwrap());
        let (handle, item) = picker(&mut runtime).await;
        assert!(runtime
            .notify_picker(handle, PickerCallback::Selected(item))
            .unwrap());
        assert!(matches!(
            runtime.try_recv_request(),
            Some(PluginRequest::Action(Action::OpenBufferById(42)))
        ));
    }

    #[tokio::test]
    async fn buffer_picker_lists_and_opens_existing_buffers() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("buffer_picker").await.unwrap();

        runtime.execute_command("BufferPicker").await.unwrap();

        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::EditorInfo(request_id) => request_id,
            _ => panic!("unexpected plugin request"),
        };

        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "buffers": [
                        {
                            "id": 41,
                            "name": "/workspace/src/main.rs",
                            "path": "/workspace/src/main.rs",
                            "display_path": "src/main.rs",
                            "dirty": false,
                            "active": true,
                            "alternate": false,
                            "line": 4,
                            "column": 8
                        },
                        {
                            "id": 42,
                            "name": "[No Name]",
                            "path": null,
                            "display_path": null,
                            "dirty": true,
                            "active": false,
                            "alternate": true,
                            "line": 0,
                            "column": 0
                        },
                        {
                            "id": 43,
                            "name": "[No Name]",
                            "path": null,
                            "display_path": null,
                            "dirty": false,
                            "active": false,
                            "alternate": false,
                            "line": 0,
                            "column": 0
                        }
                    ],
                }),
            )
            .await
            .unwrap();

        let (handle, items) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                owner,
                handle,
                title,
                items,
                options,
            } => {
                assert_eq!(owner, "buffer_picker");
                assert_eq!(title.as_deref(), Some("Buffers"));
                assert_eq!(items[0].id, "buffer:41");
                assert_eq!(items[0].label, "main.rs");
                assert_eq!(items[0].kind.as_deref(), Some("FilePath"));
                assert_eq!(items[0].annotation.as_deref(), Some("src"));
                assert_eq!(items[0].detail.as_deref(), Some("current"));
                assert_eq!(
                    items[0].preview,
                    Some(crate::ui::PickerPreview::Location {
                        path: "/workspace/src/main.rs".to_string(),
                        line: Some(4),
                        column: Some(8),
                        matches: Vec::new(),
                    })
                );
                assert_eq!(items[1].id, "buffer:42");
                assert_eq!(items[1].label, "[No Name] #42");
                assert_eq!(items[1].kind.as_deref(), Some("Buffer"));
                assert_eq!(items[1].detail.as_deref(), Some("● modified"));
                assert!(items[1].preview.is_none());
                assert_eq!(items[2].id, "buffer:43");
                assert_eq!(items[2].label, "[No Name] #43");
                assert!(items[2].preview.is_none());
                assert_ne!(items[1].id, items[2].id);
                assert_eq!(options.initial_selection.as_deref(), Some("buffer:42"));
                assert_eq!(options.status.as_deref(), Some("3 buffers · 1 modified"));
                assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
                assert_eq!(
                    options
                        .actions
                        .iter()
                        .map(|action| action.action.as_str())
                        .collect::<Vec<_>>(),
                    ["open_horizontal", "open_vertical", "toggle_preview"]
                );
                (handle, items)
            }
            _ => panic!("unexpected plugin request"),
        };

        runtime
            .notify_picker(
                handle,
                PickerCallback::Action {
                    action: "toggle_preview".to_string(),
                    item: Some(items[0].clone()),
                    query: "main".to_string(),
                },
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } => {
                assert_eq!(id, handle.get());
                assert!(items.iter().all(|item| item.preview.is_none()));
            }
            _ => panic!("preview toggle should update the existing picker"),
        }

        runtime
            .notify_picker(
                handle,
                PickerCallback::Action {
                    action: "toggle_preview".to_string(),
                    item: Some(items[0].clone()),
                    query: "main".to_string(),
                },
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } => {
                assert_eq!(id, handle.get());
                assert!(items[0].preview.is_some());
                assert!(items[1].preview.is_none());
                assert!(items[2].preview.is_none());
            }
            _ => panic!("enabling previews should restore file-backed buffer previews"),
        }

        runtime
            .notify_picker(
                handle,
                PickerCallback::Action {
                    action: "open_vertical".to_string(),
                    item: Some(items[1].clone()),
                    query: String::new(),
                },
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::Action(Action::Print(message)) => {
                assert!(message.contains("unnamed buffer"));
            }
            _ => panic!("unnamed buffers must remain in the existing picker"),
        }

        runtime
            .notify_picker(handle, PickerCallback::Selected(items[2].clone()))
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::Action(Action::OpenBufferById(id)) => assert_eq!(id, 43),
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn buffer_picker_opens_file_splits_at_the_saved_utf8_cursor() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("buffer_picker").await.unwrap();
        runtime.execute_command("BufferPicker").await.unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::EditorInfo(request_id) => request_id,
            _ => panic!("expected the open-buffer snapshot"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "buffers": [{
                        "id": 12,
                        "name": "/workspace/src/other.rs",
                        "path": "/workspace/src/other.rs",
                        "display_path": "src/other.rs",
                        "dirty": true,
                        "active": true,
                        "alternate": false,
                        "line": 7,
                        "column": 11
                    }]
                }),
            )
            .await
            .unwrap();
        let (handle, item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, items, .. } => (handle, items[0].clone()),
            _ => panic!("expected the modern buffer picker"),
        };

        runtime
            .notify_picker(
                handle,
                PickerCallback::Action {
                    action: "open_horizontal".to_string(),
                    item: Some(item),
                    query: String::new(),
                },
            )
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ClosePicker { id } => assert_eq!(id, handle.get()),
            PluginRequest::Action(Action::Print(message)) => {
                panic!("split selection should close its picker, printed {message:?}")
            }
            _ => panic!("split selection should close its picker"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenLocation { location, target } => {
                assert_eq!(location.path, "/workspace/src/other.rs");
                assert_eq!(location.line, 7);
                assert_eq!(location.column, 11);
                assert_eq!(
                    location.column_encoding,
                    crate::plugin::LocationColumnEncoding::Utf8Byte
                );
                assert_eq!(target, crate::plugin::OpenLocationTarget::Horizontal);
            }
            PluginRequest::Action(Action::Print(message)) => {
                panic!("split selection should preserve the saved cursor, printed {message:?}")
            }
            _ => panic!("split selection should preserve the saved cursor"),
        }
    }

    #[tokio::test]
    async fn cool_search_clears_search_highlight_on_non_search_movement() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("cool_search").await.unwrap();

        runtime
            .notify("search:highlighted", serde_json::json!({}))
            .await
            .unwrap();
        runtime
            .notify(
                "cursor:moved",
                serde_json::json!({
                    "mode": "Normal",
                    "cause": "FindNext",
                }),
            )
            .await
            .unwrap();

        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .notify(
                "cursor:moved",
                serde_json::json!({
                    "mode": "Normal",
                    "cause": "MoveRight",
                }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::Action(Action::ClearSearchHighlight) => {}
            _ => panic!("unexpected plugin request"),
        }

        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn cool_search_clears_search_highlight_on_insert_mode() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("cool_search").await.unwrap();

        runtime
            .notify("search:highlighted", serde_json::json!({}))
            .await
            .unwrap();
        runtime
            .notify(
                "mode:changed",
                serde_json::json!({
                    "from": "Normal",
                    "to": "Insert",
                }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::Action(Action::ClearSearchHighlight) => {}
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .notify(
                "cursor:moved",
                serde_json::json!({
                    "mode": "Normal",
                    "cause": "MoveRight",
                }),
            )
            .await
            .unwrap();

        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn indent_guides_reads_the_latest_viewport_snapshot() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.try_recv_request(),
            Some(PluginRequest::SetDecorations { .. })
        ));

        let mut next_layout = sample_indent_layout();
        next_layout["cursor"]["y"] = serde_json::json!(3);
        runtime.set_snapshot("viewport_layout", next_layout);
        runtime
            .notify("buffer:changed", serde_json::json!({}))
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.try_recv_request(),
            Some(PluginRequest::SetDecorations { .. })
        ));
    }

    #[tokio::test]
    async fn indent_guides_reuses_a_scope_until_the_cursor_crosses_a_level() {
        drain_requests();
        let mut layout = sample_indent_layout();
        layout["rows"][1]["text"] = serde_json::json!("        first();");
        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", layout.clone());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.try_recv_request(),
            Some(PluginRequest::SetDecorations { .. })
        ));
        for (line, changed) in [(1, false), (2, false), (3, true), (2, true)] {
            layout["cursor"]["y"] = serde_json::json!(line);
            runtime.set_snapshot("viewport_layout", layout.clone());
            runtime
                .notify("cursor:moved", serde_json::json!({}))
                .await
                .unwrap();
            assert_eq!(
                matches!(
                    ACTION_DISPATCHER.try_recv_request(),
                    Some(PluginRequest::SetDecorations { .. })
                ),
                changed
            );
        }
    }

    #[tokio::test]
    async fn indent_guides_skip_same_line_edits_without_indentation_changes() {
        drain_requests();

        let mut layout = sample_indent_layout();
        layout["indentation_key"] = serde_json::json!("0:0:0;1:4:0;2:8:0;3:4:0;4:0:0;");
        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", layout.clone());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.try_recv_request(),
            Some(PluginRequest::SetDecorations { .. })
        ));

        layout["revision"] = serde_json::json!(2);
        layout["cursor"]["x"] = serde_json::json!(9);
        layout["rows"][2]["text"] = serde_json::json!("        updated();");
        runtime.set_snapshot("viewport_layout", layout.clone());
        runtime
            .notify("cursor:moved", serde_json::json!({}))
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        layout["revision"] = serde_json::json!(3);
        layout["rows"][2]["text"] = serde_json::json!("            updated();");
        layout["indentation_key"] = serde_json::json!("0:0:0;1:4:0;2:12:0;3:4:0;4:0:0;");
        runtime.set_snapshot("viewport_layout", layout.clone());
        runtime
            .notify("buffer:changed", serde_json::json!({}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.try_recv_request(),
            Some(PluginRequest::SetDecorations { .. })
        ));

        layout["cursor"]["y"] = serde_json::json!(3);
        runtime.set_snapshot("viewport_layout", layout);
        runtime
            .notify("cursor:moved", serde_json::json!({}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.try_recv_request(),
            Some(PluginRequest::SetDecorations { .. })
        ));
    }

    #[tokio::test]
    async fn indent_guides_renders_decorations_from_viewport_layout_response() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetDecorations {
                namespace,
                decorations,
            } => {
                assert_eq!(namespace, "indent-guides");
                assert_eq!(decorations[0].buffer_index, Some(3));
                assert_eq!(decorations[0].line, 1);
                assert_eq!(decorations[0].text, "\u{2502}   ");
                assert!(decorations
                    .iter()
                    .any(|decoration| decoration.line == 2 && decoration.priority == 1024));
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn indent_guides_handles_non_tabstop_indentation() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", non_tabstop_indent_layout());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetDecorations { decorations, .. } => {
                let active = decorations
                    .iter()
                    .find(|decoration| decoration.priority == 1024)
                    .unwrap();
                assert_eq!(active.line, 1);
                assert_eq!(active.column, 32);
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn indent_guides_reuses_precomputed_widths_and_infers_blank_runs() {
        drain_requests();

        let mut layout = sample_indent_layout();
        layout["cursor"]["y"] = serde_json::json!(3);
        layout["rows"] = serde_json::json!([
            { "line": 0, "text": "root", "first_segment": true, "indent_width": 0 },
            { "line": 1, "text": "not visibly indented", "first_segment": true, "indent_width": 8 },
            { "line": 2, "text": "", "first_segment": true, "indent_width": 0 },
            { "line": 3, "text": "   ", "first_segment": true, "indent_width": 3 },
            { "line": 4, "text": "", "first_segment": true, "indent_width": 0 },
            { "line": 5, "text": "tail", "first_segment": true, "indent_width": 4 }
        ]);
        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", layout);

        runtime.load_bundled_plugin("indent_guides").await.unwrap();

        let PluginRequest::SetDecorations { decorations, .. } = ACTION_DISPATCHER.recv_request()
        else {
            panic!("unexpected plugin request");
        };
        assert_eq!(
            decorations
                .iter()
                .find(|decoration| decoration.line == 1 && decoration.priority == 1)
                .unwrap()
                .text,
            "\u{2502}   \u{2502}   "
        );
        for line in 2..=4 {
            assert_eq!(
                decorations
                    .iter()
                    .find(|decoration| decoration.line == line && decoration.priority == 1)
                    .unwrap()
                    .text,
                "\u{2502}   "
            );
        }
        assert!(decorations
            .iter()
            .any(|decoration| decoration.line == 3 && decoration.priority == 1024));
    }

    #[tokio::test]
    async fn indent_guides_rebuild_theme_styles_without_layout_changes() {
        drain_requests();

        let original = Color::Rgb {
            r: 40,
            g: 41,
            b: 42,
        };
        let original_active = Color::Rgb {
            r: 80,
            g: 81,
            b: 82,
        };
        let updated = Color::Rgb {
            r: 90,
            g: 91,
            b: 92,
        };
        let updated_active = Color::Rgb {
            r: 120,
            g: 121,
            b: 122,
        };
        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(original, original_active),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();

        let _ = ACTION_DISPATCHER.recv_request();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(updated, updated_active),
        );
        runtime
            .notify("theme:changed", serde_json::json!({ "name": "updated" }))
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetDecorations { decorations, .. } => {
                assert_eq!(decorations[0].style.fg, Some(updated));
                assert_eq!(
                    decorations
                        .iter()
                        .find(|decoration| decoration.priority == 1024)
                        .unwrap()
                        .style
                        .fg,
                    Some(updated_active)
                );
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn indent_guides_clears_decorations_on_deactivate() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            sample_indent_editor_info(
                Color::Rgb {
                    r: 40,
                    g: 41,
                    b: 42,
                },
                Color::Rgb {
                    r: 80,
                    g: 81,
                    b: 82,
                },
            ),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("indent_guides").await.unwrap();
        let _ = ACTION_DISPATCHER.recv_request();

        runtime.deactivate_all().await.unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ClearDecorations { namespace } => {
                assert_eq!(namespace, "indent-guides");
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn inlay_hints_requests_visible_range_and_sets_eol_decorations() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            serde_json::json!({
                "theme": {
                    "colors": {
                        "editorInlayHint.typeForeground": "#c8c8c8",
                        "editor.background": "#0a141e",
                    },
                    "gutter_style": { "fg": null },
                }
            }),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("inlay_hints").await.unwrap();

        let _config_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key, None);
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        let hints_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::InlayHints { request_id, range } => {
                let range = range.unwrap();
                assert_eq!(range.start.line, 0);
                assert_eq!(range.end.line, 5);
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime
            .resolve_request(
                hints_request_id,
                serde_json::json!({
                    "ok": true,
                    "hints": [{
                        "kind": 1,
                        "position": { "line": 1, "character": 8 },
                        "label": [{ "value": ": String" }],
                    }],
                }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetDecorations {
                namespace,
                decorations,
            } => {
                assert_eq!(namespace, "inlay-hints");
                assert_eq!(decorations.len(), 1);
                assert_eq!(decorations[0].line, 1);
                assert_eq!(decorations[0].anchor, crate::plugin::DecorationAnchor::Eol);
                assert_eq!(decorations[0].text, " => String");
                assert_eq!(decorations[0].priority, 1001);
                assert_eq!(
                    decorations[0].style.fg,
                    Some(crate::color::Color::Rgb {
                        r: 90,
                        g: 96,
                        b: 101,
                    })
                );
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn inlay_hints_retry_after_a_recoverable_lsp_error() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            serde_json::json!({
                "theme": {
                    "colors": {
                        "editorInlayHint.typeForeground": "#c8c8c8",
                        "editor.background": "#0a141e",
                    },
                    "gutter_style": { "fg": null },
                }
            }),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("inlay_hints").await.unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::GetConfig { .. }
        ));
        let hints_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::InlayHints { request_id, .. } => request_id,
            _ => panic!("expected initial inlay-hint request"),
        };
        runtime
            .resolve_request(
                hints_request_id,
                serde_json::json!({
                    "ok": false,
                    "hints": [],
                    "error": "content modified",
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::ClearDecorations { .. }
        ));

        let timer_id = {
            runtime.lua_state("inlay_hints")["timer"]
                .as_str()
                .expect("expected retry timer")
                .to_string()
        };
        runtime.cancel_test_timeout(&timer_id);
        runtime
            .notify(
                "timeout:callback",
                serde_json::json!({ "timer_id": timer_id }),
            )
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::InlayHints { .. }
        ));
    }

    #[tokio::test]
    async fn inlay_hints_bound_pathological_same_line_results() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            serde_json::json!({
                "theme": {
                    "colors": {
                        "editorInlayHint.typeForeground": "#c8c8c8",
                        "editor.background": "#0a141e",
                    },
                    "gutter_style": { "fg": null },
                }
            }),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("inlay_hints").await.unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::GetConfig { .. }
        ));
        let hints_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::InlayHints { request_id, .. } => request_id,
            _ => panic!("expected inlay-hint request"),
        };
        let hints = (0..1_000)
            .map(|index| {
                serde_json::json!({
                    "kind": 1,
                    "position": { "line": 1, "character": index },
                    "label": ": Type"
                })
            })
            .collect::<Vec<_>>();

        runtime
            .resolve_request(
                hints_request_id,
                serde_json::json!({ "ok": true, "hints": hints }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetDecorations { decorations, .. } => {
                assert_eq!(decorations.len(), 1);
                assert_eq!(decorations[0].line, 1);
                assert_eq!(decorations[0].text.matches("Type").count(), 24);
            }
            _ => panic!("expected bounded inlay-hint decorations"),
        }
    }

    #[tokio::test]
    async fn inlay_hints_ignore_stale_layout_and_render_configured_parameter_hints() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "editor_info",
            serde_json::json!({
                "theme": {
                    "colors": {
                        "editorInlayHint.typeForeground": "#c8c8c8",
                        "editor.background": "#0a141e"
                    },
                    "gutter_style": { "fg": null }
                }
            }),
        );
        runtime.set_snapshot("viewport_layout", sample_indent_layout());
        runtime.load_bundled_plugin("inlay_hints").await.unwrap();
        let config_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, .. } => request_id,
            _ => panic!("unexpected plugin request"),
        };
        let _initial_hints_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::InlayHints { request_id, .. } => request_id,
            _ => panic!("unexpected plugin request"),
        };

        runtime
            .resolve_request(
                config_request_id,
                serde_json::json!({
                    "value": {
                        "plugin_config": {
                            "inlay_hints": { "parameter_hints": true }
                        }
                    }
                }),
            )
            .await
            .unwrap();
        let hints_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::InlayHints { request_id, .. } => request_id,
            _ => panic!("unexpected plugin request"),
        };

        runtime
            .resolve_request(
                hints_request_id,
                serde_json::json!({
                    "ok": true,
                    "hints": [
                        {
                            "kind": 1,
                            "position": { "line": 1, "character": 8 },
                            "label": ": String"
                        },
                        {
                            "kind": 2,
                            "position": { "line": 1, "character": 1 },
                            "label": "arg:"
                        },
                        {
                            "kind": 1,
                            "position": { "line": 1, "character": 3 },
                            "label": ": Number"
                        }
                    ]
                }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetDecorations { decorations, .. } => {
                assert_eq!(decorations.len(), 1);
                assert_eq!(decorations[0].text, " <- (arg) => Number,String");
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn fidget_renders_lsp_progress_in_overlay() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("fidget").await.unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::EditorInfo(request_id) => request_id,
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "size": [80, 24],
                    "theme": {
                        "ui_style": {
                            "muted": {
                                "fg": { "Rgb": { "r": 153, "g": 153, "b": 153 } },
                                "bg": { "Rgb": { "r": 17, "g": 17, "b": 17 } },
                                "bold": false,
                                "italic": false
                            },
                            "popup_title": {
                                "fg": { "Rgb": { "r": 238, "g": 238, "b": 238 } },
                                "bg": { "Rgb": { "r": 34, "g": 34, "b": 34 } },
                                "bold": true,
                                "italic": false
                            }
                        }
                    }
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::CreateOverlay { id, config } => {
                assert_eq!(id, "fidget-progress");
                assert_eq!(config.max_width, 60);
                assert!(matches!(
                    config.overflow,
                    crate::plugin::OverlayOverflow::TruncateLeft
                ));
                assert_eq!(config.truncate_marker, "…");
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateOverlay { id, lines } => {
                assert_eq!(id, "fidget-progress");
                assert!(lines.is_empty());
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .notify(
                "lsp:progress",
                serde_json::json!({
                    "token": "index",
                    "value": {
                        "kind": "begin",
                        "title": "Indexing",
                        "message": "Loading",
                        "percentage": 25,
                    },
                    "lsp_client": { "name": "rust_analyzer" },
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateOverlay { id, lines } => {
                assert_eq!(id, "fidget-progress");
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[0].0, "Loading (25%) Indexing");
                assert_eq!(lines[1].0, "rust-analyzer ⠋");
                assert!(lines.iter().all(|(_, style)| style.bg.is_none()));
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn fidget_handles_numeric_tokens_typed_overrides_and_future_progress_variants() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("fidget").await.unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::EditorInfo(request_id) => request_id,
            _ => panic!("expected Fidget editor information request"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({ "size": [80, 24], "theme": { "ui_style": {} } }),
            )
            .await
            .unwrap();
        drain_requests();

        runtime
            .notify(
                "lsp:progress",
                serde_json::json!({
                    "token": 42,
                    "kind": "begin",
                    "message": "Override",
                    "percentage": 65,
                    "title": "Explicit title",
                    "value": {
                        "kind": "begin",
                        "title": "Nested title",
                        "message": "Nested message",
                        "percentage": 25,
                    },
                    "lsp_client": { "name": "rust_analyzer" },
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateOverlay { id, lines } => {
                assert_eq!(id, "fidget-progress");
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[0].0, "Override (65%) Explicit title");
                assert_eq!(lines[1].0, "rust-analyzer ⠋");
            }
            _ => panic!("expected typed Fidget overlay update"),
        }

        runtime
            .notify(
                "lsp:progress",
                serde_json::json!({
                    "token": 42,
                    "value": { "kind": "future_progress", "message": "Ignore me" },
                    "lsp_client": { "name": "rust_analyzer" },
                }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn fidget_cancels_animation_and_completion_timers() {
        drain_requests();
        let mut runtime = Runtime::new();
        let timeout_count = runtime.pending_timeout_count();
        runtime.load_bundled_plugin("fidget").await.unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::EditorInfo(request_id) => request_id,
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({ "size": [80, 24], "theme": { "ui_style": {} } }),
            )
            .await
            .unwrap();
        drain_requests();

        runtime
            .notify(
                "lsp:progress",
                serde_json::json!({
                    "token": "index",
                    "value": { "kind": "begin", "title": "Indexing" }
                }),
            )
            .await
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);

        runtime
            .notify(
                "lsp:progress",
                serde_json::json!({
                    "token": "index",
                    "value": { "kind": "end", "message": "Done" }
                }),
            )
            .await
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);

        runtime.deactivate_all().await.unwrap();

        assert_eq!(runtime.pending_timeout_count(), timeout_count);
    }

    #[tokio::test]
    async fn bundled_plugin_deactivation_cancels_pending_refresh_timers() {
        drain_requests();

        for (name, source, event, payload) in [
            (
                "inlay_hints",
                include_str!("../../plugins/inlay_hints.lua"),
                "buffer:changed",
                serde_json::json!({}),
            ),
            (
                "barbecue",
                include_str!("../../plugins/barbecue.lua"),
                "buffer:changed",
                serde_json::json!({}),
            ),
        ] {
            let mut runtime = Runtime::new();
            let timeout_count = runtime.pending_timeout_count();
            runtime.set_snapshot("viewport_layout", sample_indent_layout());
            runtime.set_snapshot("windows", serde_json::json!({ "windows": [] }));
            runtime.set_snapshot(
                "editor_info",
                serde_json::json!({
                    "size": [80, 24],
                    "theme": { "ui_style": {}, "colors": {}, "gutter_style": {} }
                }),
            );
            runtime
                .load_plugin_at(name, format!("plugins/{name}.lua"), source)
                .await
                .unwrap();
            drain_requests();

            runtime.notify(event, payload).await.unwrap();
            assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);

            runtime.deactivate_all().await.unwrap();
            assert_eq!(runtime.pending_timeout_count(), timeout_count);
            drain_requests();
        }
    }

    #[tokio::test]
    async fn project_search_cancels_pending_debounce_when_picker_closes() {
        drain_requests();
        let mut runtime = Runtime::new();
        let timeout_count = runtime.pending_timeout_count();
        load_project_search(&mut runtime).await;
        let handle = open_project_search_picker(&mut runtime).await;

        runtime
            .notify_picker(handle, PickerCallback::Query("needle".to_string()))
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);

        // Typing clears the previous rows and shows search progress before the debounce fires.
        assert!(matches!(ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerItems { id, items } if id == handle.get() && items.is_empty()));
        assert!(matches!(ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()));
        assert!(matches!(ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBadges { id, .. } if id == handle.get()));

        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();

        assert_eq!(runtime.pending_timeout_count(), timeout_count);
        assert!(runtime.picker_plugin(handle).is_none());
        assert!(!runtime
            .notify_picker(handle, PickerCallback::Query("stale".to_string()))
            .unwrap());
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn project_search_recreates_a_restored_export_without_stealing_focus() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_project_search(&mut runtime).await;
        runtime
            .notify(
                "editor:panes_restore",
                serde_json::json!({
                    "panels": [{ "id": "project-search-results", "visible": true }]
                }),
            )
            .await
            .unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "project_search");
                assert_eq!(key, "exported_panel");
                request_id
            }
            _ => panic!("expected exported-panel storage request"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "value": {
                        "items": [],
                        "query": "needle",
                        "hidden": false,
                        "ignored": false,
                        "follow": false,
                        "regex": true,
                        "preview": true,
                        "truncated": false
                    }
                }),
            )
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreatePanel { id, .. } if id == "project-search-results"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanel { id, .. } if id == "project-search-results"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn project_search_deactivation_cancels_debounce_and_releases_picker() {
        drain_requests();
        let mut runtime = Runtime::new();
        let timeout_count = runtime.pending_timeout_count();
        load_project_search(&mut runtime).await;
        let handle = open_project_search_picker(&mut runtime).await;
        runtime
            .notify_picker(handle, PickerCallback::Query("needle".to_string()))
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);

        runtime.deactivate_all().await.unwrap();

        assert_eq!(runtime.pending_timeout_count(), timeout_count);
        assert!(runtime.picker_plugin(handle).is_none());
        drain_requests();
    }

    #[tokio::test]
    async fn barbecue_handles_large_symbol_lists_and_opens_symbol_action() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.set_snapshot(
            "windows",
            serde_json::json!({
                "windows": [
                    {
                        "window_id": 7,
                        "buffer_index": 2,
                        "document_id": 42,
                        "buffer_path": "/repo/plugins/example.rs",
                        "breadcrumb_components": ["plugins", "example.rs"],
                        "revision": 4,
                        "cursor": { "x": 1, "y": 906 },
                        "lsp_position": { "line": 906, "character": 1 },
                    },
                    {
                        "window_id": 8,
                        "buffer_index": 2,
                        "document_id": 42,
                        "buffer_path": "/repo/plugins/example.rs",
                        "breadcrumb_components": ["plugins", "example.rs"],
                        "revision": 4,
                        "cursor": { "x": 1, "y": 905 },
                        "lsp_position": { "line": 905, "character": 1 },
                    }
                ]
            }),
        );
        runtime.set_snapshot(
            "editor_info",
            serde_json::json!({
                "theme": {
                    "style": {
                        "fg": null,
                        "bg": "#111111",
                        "bold": false,
                        "italic": false
                    }
                }
            }),
        );
        runtime.load_bundled_plugin("barbecue").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateWindowBar { .. }
        ));
        let config_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, .. } => request_id,
            _ => panic!("unexpected plugin request"),
        };
        let windows_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetWindows { request_id } => request_id,
            _ => panic!("expected Barbecue windows request"),
        };

        runtime
            .resolve_request(
                config_request_id,
                serde_json::json!({
                    "value": {
                        "cwd": "/repo",
                        "plugin_config": {
                            "barbecue": { "separator": "›" }
                        }
                    }
                }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                windows_request_id,
                serde_json::json!({
                    "windows": [
                        {
                            "window_id": 7,
                            "buffer_index": 2,
                            "document_id": 42,
                            "buffer_path": "/repo/plugins/example.rs",
                            "breadcrumb_components": ["plugins", "example.rs"],
                            "revision": 4,
                            "cursor": { "x": 1, "y": 906 },
                            "lsp_position": { "line": 906, "character": 1 },
                        },
                        {
                            "window_id": 8,
                            "buffer_index": 2,
                            "document_id": 42,
                            "buffer_path": "/repo/plugins/example.rs",
                            "breadcrumb_components": ["plugins", "example.rs"],
                            "revision": 4,
                            "cursor": { "x": 1, "y": 905 },
                            "lsp_position": { "line": 905, "character": 1 },
                        }
                    ]
                }),
            )
            .await
            .unwrap();
        let mut symbol_request_id = None;
        let mut symbol_request_count = 0;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::DocumentSymbols {
                request_id,
                buffer_index,
            } = request
            {
                assert_eq!(buffer_index, Some(2));
                symbol_request_id = Some(request_id);
                symbol_request_count += 1;
            }
        }
        let symbol_request_id = symbol_request_id.expect("expected symbol request");
        assert_eq!(symbol_request_count, 1);

        let mut symbols = (0..1_000)
            .map(|index| {
                let (id, name, parent_id, depth, start_line, end_line) = if index == 905 {
                    (
                        "root:905:outer".to_string(),
                        "outer".to_string(),
                        serde_json::Value::Null,
                        0,
                        905,
                        908,
                    )
                } else if index == 906 {
                    (
                        "root:905:outer:0:inner".to_string(),
                        "inner".to_string(),
                        serde_json::json!("root:905:outer"),
                        1,
                        906,
                        907,
                    )
                } else {
                    (
                        format!("symbol-{index}"),
                        format!("symbol_{index}"),
                        serde_json::Value::Null,
                        0,
                        index,
                        index + 1,
                    )
                };
                serde_json::json!({
                    "id": id,
                    "parent_id": parent_id,
                    "name": name,
                    "kind_name": "Function",
                    "file": "plugins/example.rs",
                    "depth": depth,
                    "range": {
                        "start": { "line": start_line, "character": 0 },
                        "end": { "line": end_line, "character": 0 }
                    },
                    "selection_range": {
                        "start": { "line": start_line, "character": 0 },
                        "end": { "line": start_line, "character": 5 }
                    }
                })
            })
            .collect::<Vec<_>>();
        symbols[906]["range"]["end"] = serde_json::json!({"line": 906, "character": 6});
        runtime
            .resolve_request(
                symbol_request_id,
                serde_json::json!({
                    "ok": true,
                    "file": "plugins/example.rs",
                    "buffer_index": 2,
                    "document_id": 42,
                    "revision": 4,
                    "symbols": symbols,
                }),
            )
            .await
            .unwrap();

        let mut saw_outer = false;
        let mut saw_inner = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::UpdateWindowBar {
                window_id,
                segments,
                ..
            } = request
            {
                let outer = segments.iter().any(|segment| segment.text == "󰊕 outer");
                let inner = segments.iter().any(|segment| segment.text == "󰊕 inner");
                if window_id == 7 {
                    assert!(outer && inner);
                    saw_inner = true;
                } else if window_id == 8 {
                    assert!(outer && !inner);
                    saw_outer = true;
                }
            }
        }
        assert!(saw_outer && saw_inner);

        // The same outline serves both splits. Moving across an exclusive
        // UTF-16 boundary on one line must still change the active symbol.
        for (line, character, expected) in [
            (906, 6, "symbol:root:905:outer"),
            (906, 5, "symbol:root:905:outer:0:inner"),
            (922, 1, "symbol:symbol-922"),
            (906, 1, "symbol:root:905:outer:0:inner"),
        ] {
            runtime
                .notify(
                    "cursor:moved",
                    serde_json::json!({
                        "window_id": 7, "x": 1, "y": line, "lsp_character": character
                    }),
                )
                .await
                .unwrap();
            let Some(PluginRequest::UpdateWindowBar {
                window_id,
                segments,
                ..
            }) = ACTION_DISPATCHER.try_recv_request()
            else {
                panic!("missing breadcrumb update at {line}:{character}");
            };
            assert_eq!(window_id, 7);
            assert_eq!(segments.last().unwrap().id.as_deref(), Some(expected));
        }

        runtime
            .notify(
                "window_bar:action:barbecue",
                serde_json::json!({ "action": "jump:42:root:905:outer:0:inner" }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenLocation { location, .. } => {
                assert_eq!(location.path, "plugins/example.rs");
                assert_eq!(location.line, 906);
                assert_eq!(location.column, 0);
                assert_eq!(
                    location.column_encoding,
                    crate::plugin::LocationColumnEncoding::Utf16
                );
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn barbecue_debounced_refresh_uses_live_window_cursor() {
        drain_requests();

        let stale_windows = serde_json::json!({
            "windows": [{
                "window_id": 7,
                "buffer_index": 2,
                "document_id": 42,
                "buffer_path": "/repo/src/main.rs",
                "breadcrumb_components": ["src", "main.rs"],
                "revision": 4,
                "cursor": { "x": 1, "y": 48 },
                "lsp_position": { "line": 48, "character": 1 },
            }]
        });
        let symbols = serde_json::json!([
            {
                "id": "detached-paste-bytes",
                "parent_id": null,
                "name": "DETACHED_PASTE_CHUNK_BYTES",
                "kind_name": "Constant",
                "file": "/repo/src/main.rs",
                "depth": 0,
                "range": {
                    "start": { "line": 47, "character": 0 },
                    "end": { "line": 49, "character": 0 }
                },
                "selection_range": {
                    "start": { "line": 47, "character": 6 },
                    "end": { "line": 47, "character": 32 }
                }
            },
            {
                "id": "run",
                "parent_id": null,
                "name": "run",
                "kind_name": "Function",
                "file": "/repo/src/main.rs",
                "depth": 0,
                "range": {
                    "start": { "line": 81, "character": 0 },
                    "end": { "line": 126, "character": 0 }
                },
                "selection_range": {
                    "start": { "line": 81, "character": 9 },
                    "end": { "line": 81, "character": 12 }
                }
            }
        ]);

        let mut runtime = Runtime::new();
        runtime.set_snapshot("windows", stale_windows.clone());
        runtime.set_snapshot(
            "editor_info",
            serde_json::json!({
                "theme": {
                    "style": {
                        "fg": null,
                        "bg": "#111111",
                        "bold": false,
                        "italic": false
                    }
                }
            }),
        );
        runtime.load_bundled_plugin("barbecue").await.unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreateWindowBar { .. }
        ));
        let config_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, .. } => request_id,
            _ => panic!("expected Barbecue config request"),
        };
        runtime
            .resolve_request(
                config_request_id,
                serde_json::json!({
                    "value": {
                        "cwd": "/repo",
                        "plugin_config": { "barbecue": {} }
                    }
                }),
            )
            .await
            .unwrap();

        let initial_symbols_request_id = loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::DocumentSymbols { request_id, .. } => break request_id,
                PluginRequest::GetWindows { request_id } => {
                    runtime
                        .resolve_request(request_id, stale_windows.clone())
                        .await
                        .unwrap();
                }
                PluginRequest::CreateWindowBar { .. } | PluginRequest::UpdateWindowBar { .. } => {}
                _ => panic!("unexpected Barbecue startup request"),
            }
        };
        runtime
            .resolve_request(
                initial_symbols_request_id,
                serde_json::json!({
                    "ok": true,
                    "file": "/repo/src/main.rs",
                    "buffer_index": 2,
                    "document_id": 42,
                    "revision": 4,
                    "symbols": symbols.clone(),
                }),
            )
            .await
            .unwrap();
        drain_requests();

        runtime
            .notify(
                "cursor:moved",
                serde_json::json!({
                    "window_id": 7,
                    "x": 8,
                    "y": 97,
                    "lsp_character": 8,
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateWindowBar { segments, .. }
                if segments.iter().any(|segment| segment.text.contains("run"))
                    && !segments.iter().any(|segment| segment.text.contains("DETACHED_PASTE_CHUNK_BYTES"))
        ));

        runtime
            .notify(
                "buffer:changed",
                serde_json::json!({
                    "buffer_id": 2,
                    "revision": 5,
                    "cursor": { "line": 97, "column": 8 },
                }),
            )
            .await
            .unwrap();
        let timer_id = {
            runtime.lua_state("barbecue")["timer"]
                .as_str()
                .expect("expected Barbecue refresh timer")
                .to_string()
        };
        runtime.cancel_test_timeout(&timer_id);
        runtime
            .notify(
                "timeout:callback",
                serde_json::json!({ "timer_id": timer_id }),
            )
            .await
            .unwrap();

        let refresh_windows_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetWindows { request_id } => request_id,
            _ => panic!("expected live Barbecue windows refresh"),
        };
        runtime
            .resolve_request(
                refresh_windows_request_id,
                serde_json::json!({
                    "windows": [{
                        "window_id": 7,
                        "buffer_index": 2,
                        "document_id": 42,
                        "buffer_path": "/repo/src/main.rs",
                        "breadcrumb_components": ["src", "main.rs"],
                        "revision": 5,
                        "cursor": { "x": 8, "y": 97 },
                        "lsp_position": { "line": 97, "character": 8 },
                    }]
                }),
            )
            .await
            .unwrap();

        let refreshed_symbols_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::DocumentSymbols { request_id, .. } => request_id,
            PluginRequest::UpdateWindowBar { .. } => {
                panic!("Barbecue redrew before refreshed symbols were available");
            }
            _ => panic!("unexpected Barbecue refresh request"),
        };
        runtime
            .notify(
                "cursor:moved",
                serde_json::json!({
                    "window_id": 7,
                    "x": 8,
                    "y": 98,
                    "lsp_character": 8,
                }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime
            .resolve_request(
                refreshed_symbols_request_id,
                serde_json::json!({
                    "ok": true,
                    "file": "/repo/src/main.rs",
                    "buffer_index": 2,
                    "document_id": 42,
                    "revision": 5,
                    "symbols": [],
                }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .notify(
                "file:saved",
                serde_json::json!({
                    "file": "/repo/src/main.rs",
                    "buffer_index": 2,
                    "document_id": 42,
                }),
            )
            .await
            .unwrap();
        let saved_windows_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetWindows { request_id } => request_id,
            _ => panic!("expected Barbecue windows request after save"),
        };
        runtime
            .resolve_request(
                saved_windows_request_id,
                serde_json::json!({
                    "windows": [{
                        "window_id": 7,
                        "buffer_index": 2,
                        "document_id": 42,
                        "buffer_path": "/repo/src/main.rs",
                        "breadcrumb_components": ["src", "main.rs"],
                        "revision": 5,
                        "cursor": { "x": 8, "y": 98 },
                        "lsp_position": { "line": 98, "character": 8 },
                    }]
                }),
            )
            .await
            .unwrap();
        let saved_symbols_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::DocumentSymbols { request_id, .. } => request_id,
            _ => panic!("expected Barbecue symbols request after save"),
        };
        runtime
            .resolve_request(
                saved_symbols_request_id,
                serde_json::json!({
                    "ok": true,
                    "file": "/repo/src/main.rs",
                    "buffer_index": 2,
                    "document_id": 42,
                    "revision": 5,
                    "symbols": [],
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdateWindowBar { segments, .. }
                if !segments.iter().any(|segment| segment.text.contains("run"))
        ));
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_bounds_pathological_porcelain_status() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        for index in 0..600 {
            fs::write(root.join(format!("untracked_{index}.txt")), "pending\n").unwrap();
        }

        let mut runtime = Runtime::new_with_permissions(HashMap::from([(
            "git".to_string(),
            PluginPermissions {
                process: vec!["git".to_string()],
                ..PluginPermissions::default()
            },
        )]));
        runtime.load_bundled_plugin("git").await.unwrap();
        let mut saw_cwd = false;
        let mut saw_config = false;
        let mut saw_info = false;
        let mut cwd_request_id = None;
        let mut config_request_id = None;
        let mut info_request_id = None;
        for _ in 0..3 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::GetConfig { request_id, key } => {
                    if key.as_deref() == Some("cwd") {
                        cwd_request_id = Some(request_id);
                        saw_cwd = true;
                    } else {
                        assert_eq!(key, None);
                        config_request_id = Some(request_id);
                        saw_config = true;
                    }
                }
                PluginRequest::EditorInfo(request_id) => {
                    info_request_id = Some(request_id);
                    saw_info = true;
                }
                _ => panic!("unexpected plugin request"),
            }
        }
        assert!(saw_cwd && saw_config && saw_info);
        runtime
            .resolve_request(
                cwd_request_id.expect("expected cwd request"),
                serde_json::json!({ "value": root.display().to_string() }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                config_request_id.expect("expected config request"),
                serde_json::json!({ "value": { "executable": "red", "plugin_config": {} } }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                info_request_id.expect("expected editor info request"),
                serde_json::json!({
                    "theme": {
                        "style": { "fg": null, "bg": null, "bold": false, "italic": false },
                        "ui_style": {
                            "muted": { "fg": null, "bg": null, "bold": false, "italic": false },
                            "popup_title": { "fg": null, "bg": null, "bold": false, "italic": false }
                        },
                        "colors": {}
                    }
                }),
            )
            .await
            .unwrap();
        runtime.execute_command("GitDashboard").await.unwrap();

        loop {
            if let PluginRequest::OpenWorkspace { id, config } = ACTION_DISPATCHER.recv_request() {
                assert_eq!(id, "git-dashboard");
                assert_eq!(config.title, "Git");
                break;
            }
        }

        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut found = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { id, model } = request {
                    assert_eq!(id, "git-dashboard");
                    assert!(!model.header.is_empty());
                    assert!(!model.rows.is_empty());
                    if model.rows.iter().any(|row| row.id == "status-truncated") {
                        assert_eq!(model.rows.len(), 502);
                        found = true;
                    }
                }
            }
            if found {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "git dashboard did not render the bounded status"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_renders_numstat_for_a_large_tracked_file_list() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-q"]);
        for index in 0..500 {
            fs::write(root.join(format!("tracked_{index}.txt")), "before\n").unwrap();
        }
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Red Test",
            "-c",
            "user.email=red@example.test",
            "commit",
            "-qm",
            "baseline",
        ]);
        for index in 0..500 {
            fs::write(root.join(format!("tracked_{index}.txt")), "after\n").unwrap();
        }
        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    let counted = model
                        .rows
                        .iter()
                        .filter(|row| {
                            row.right_segments
                                .iter()
                                .any(|segment| segment.text.contains("+1 −1"))
                        })
                        .count();
                    if counted == 500 {
                        return;
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "large file list did not receive numstat counts"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn git_menus_and_prompts_use_scoped_picker_callbacks() {
        drain_requests();

        // Submitting the branch prompt runs real Git. Resolve the plugin's cwd
        // before invoking it so the test cannot switch the checkout under test.
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.name=Red Tests",
                "-c",
                "user.email=red@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "test: initial",
            ],
        ] {
            assert!(Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success());
        }
        let mut runtime = load_git_runtime(root).await;
        drain_requests();

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "b", "row": null }),
            )
            .await
            .unwrap();
        let (menu_handle, create_item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                owner,
                handle,
                title,
                items,
                ..
            } => {
                assert_eq!(owner, "git");
                assert_eq!(title.as_deref(), Some("Branch"));
                let create_item = items
                    .into_iter()
                    .find(|item| item.id == "Create")
                    .expect("branch picker should contain Create");
                (handle, create_item)
            }
            _ => panic!("expected callback-backed branch picker"),
        };

        runtime
            .notify_picker(menu_handle, PickerCallback::Selected(create_item))
            .unwrap();
        let prompt_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackInput {
                owner,
                handle,
                title,
                initial,
            } => {
                assert_eq!(owner, "git");
                assert_eq!(title, "New branch name");
                assert_eq!(initial, "");
                handle
            }
            _ => panic!("expected callback-backed branch prompt"),
        };

        runtime
            .notify_composer(
                prompt_handle,
                ComposerCallback::Submitted("feature/readable-pickers".to_string()),
            )
            .unwrap();
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "$", "row": null }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                owner,
                title,
                items,
                ..
            } => {
                assert_eq!(owner, "git");
                assert_eq!(title.as_deref(), Some("Git command log"));
                assert!(items
                    .iter()
                    .any(|item| item.label == "git switch -c feature/readable-pickers"));
            }
            _ => panic!("expected callback-backed command log"),
        }

        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            drain_requests();
            if runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("git")
                == 0
            {
                break;
            }
            assert!(Instant::now() < deadline, "branch creation did not finish");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let branch = Command::new("git")
            .args(["symbolic-ref", "--short", "HEAD"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(branch.status.success());
        assert_eq!(
            String::from_utf8(branch.stdout).unwrap().trim(),
            "feature/readable-pickers"
        );
    }

    #[tokio::test]
    async fn git_log_and_worktree_pickers_prioritize_distinctive_names() {
        async fn next_git_picker(
            runtime: &mut Runtime,
            expected_title: &str,
        ) -> (PickerHandle, Vec<PickerItem>, PickerOptions) {
            let deadline = Instant::now() + GIT_WAIT;
            loop {
                pump_process_events(runtime).await.unwrap();
                while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                    if let PluginRequest::OpenCallbackPicker {
                        owner,
                        handle,
                        title,
                        items,
                        options,
                    } = request
                    {
                        assert_eq!(owner, "git");
                        assert_eq!(title.as_deref(), Some(expected_title));
                        return (handle, items, options);
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "{expected_title} picker did not open"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let subject = "preserve distinctive commit subjects in picker rows";
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.name=Red Tests",
                "-c",
                "user.email=red@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                subject,
            ],
        ] {
            assert!(Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success());
        }
        let mut runtime = load_git_runtime(root).await;
        drain_requests();
        let startup_deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            drain_requests();
            if runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("git")
                == 0
            {
                break;
            }
            assert!(
                Instant::now() < startup_deadline,
                "Git startup did not settle"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "l", "row": null }),
            )
            .await
            .unwrap();
        let (log_handle, commits, options) = next_git_picker(&mut runtime, "Git log").await;
        assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
        assert!(commits.iter().any(|item| item.label.contains(subject)));
        assert!(commits.iter().all(|item| {
            item.data
                .get("oid")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|oid| {
                    oid.len() == 40 && oid.bytes().all(|character| character.is_ascii_hexdigit())
                })
        }));
        assert!(runtime
            .notify_picker(log_handle, PickerCallback::Cancelled)
            .unwrap());

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "w", "row": null }),
            )
            .await
            .unwrap();
        let (menu_handle, list_item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                handle,
                title,
                items,
                options,
                ..
            } => {
                assert_eq!(title.as_deref(), Some("Worktree"));
                assert_eq!(options.item_layout, crate::ui::PickerItemLayout::Default);
                (
                    handle,
                    items.into_iter().find(|item| item.id == "List").unwrap(),
                )
            }
            _ => panic!("expected worktree action menu"),
        };
        assert!(runtime
            .notify_picker(menu_handle, PickerCallback::Selected(list_item))
            .unwrap());
        let (_, worktrees, options) = next_git_picker(&mut runtime, "Worktrees").await;
        assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
        let canonical_root = root.canonicalize().unwrap();
        let worktree = worktrees
            .iter()
            .find(|item| {
                Path::new(&item.id)
                    .canonicalize()
                    .is_ok_and(|path| path == canonical_root)
            })
            .unwrap_or_else(|| {
                panic!(
                    "current checkout {canonical_root:?} should appear in worktree rows: {:?}",
                    worktrees.iter().map(|item| &item.id).collect::<Vec<_>>()
                )
            });
        let expected_search_path = worktree.id.replace('\\', "/");
        let expected_parent = expected_search_path
            .rsplit_once('/')
            .map(|(parent, _)| parent)
            .unwrap_or_default();
        assert_eq!(worktree.label, root.file_name().unwrap().to_string_lossy());
        assert_eq!(worktree.annotation.as_deref(), Some(expected_parent));
        assert_eq!(
            worktree
                .data
                .get("search_path")
                .and_then(serde_json::Value::as_str),
            Some(expected_search_path.as_str())
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_opens_commits_as_read_only_file_and_diff_views() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let commit = |subject: &str| {
            git(&[
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                subject,
            ]);
        };

        git(&["init", "-q", "-b", "main"]);
        fs::write(root.join("changed.rs"), "before\n").unwrap();
        fs::write(root.join("old name.rs"), "renamed contents\n").unwrap();
        fs::write(root.join("removed.rs"), "deleted contents\n").unwrap();
        fs::write(root.join("binary.bin"), b"\0before").unwrap();
        git(&["add", "."]);
        commit("initial files");

        fs::write(root.join("changed.rs"), "after\n").unwrap();
        fs::rename(root.join("old name.rs"), root.join("new name.rs")).unwrap();
        fs::remove_file(root.join("removed.rs")).unwrap();
        fs::write(root.join("added.rs"), "new commit contents\n").unwrap();
        fs::write(root.join("binary.bin"), b"\0after").unwrap();
        git(&["add", "-A"]);
        commit("inspect committed file changes");
        fs::write(root.join("pending.rs"), "live working tree contents\n").unwrap();

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model
                    .rows
                    .iter()
                    .any(|row| row.id == "untracked:pending.rs")
            },
            "live working-tree change did not render before opening the commit",
        )
        .await;

        open_git_dashboard_commit(&mut runtime, "inspect committed file changes").await;
        let model = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                let changed = model.rows.iter().find(|row| row.id == "commit:changed.rs");
                let binary = model.rows.iter().find(|row| row.id == "commit:binary.bin");
                changed.is_some_and(|row| {
                    row.right_segments
                        .iter()
                        .any(|segment| segment.text.contains("+1 −1"))
                }) && binary.is_some_and(|row| {
                    row.right_segments
                        .iter()
                        .any(|segment| segment.text.contains("binary"))
                }) && model
                    .detail_document
                    .as_ref()
                    .is_some_and(|document| document.path == "added.rs")
            },
            "commit files, statistics, and initial structured diff did not render",
        )
        .await;

        for path in [
            "added.rs",
            "binary.bin",
            "changed.rs",
            "new name.rs",
            "removed.rs",
        ] {
            assert!(
                model
                    .rows
                    .iter()
                    .any(|row| row.id == format!("commit:{path}")),
                "commit file {path:?} was missing"
            );
        }
        assert!(model
            .header
            .iter()
            .any(|segment| segment.text.contains("inspect committed file changes")));
        assert!(model
            .rows
            .iter()
            .all(|row| row.id != "untracked:pending.rs"));
        let renamed = model
            .rows
            .iter()
            .find(|row| row.id == "commit:new name.rs")
            .unwrap();
        assert_eq!(
            renamed.data["entry"]["original_path"].as_str(),
            Some("old name.rs")
        );
        assert!(
            renamed
                .segments
                .iter()
                .any(|segment| segment.text.contains("old name.rs")),
            "rename segments {:?} did not contain the original path; entry {:?}",
            renamed.segments,
            renamed.data["entry"]
        );
        assert!(model
            .actions
            .iter()
            .any(|action| action.hint.id == "q" && action.hint.label == "back"));
        assert!(model.actions.iter().all(|action| {
            !matches!(
                action.hint.id.as_str(),
                "s" | "u" | "x" | "S" | "U" | "X" | "c"
            )
        }));

        let changed = model
            .rows
            .iter()
            .find(|row| row.id == "commit:changed.rs")
            .unwrap()
            .clone();
        let changed_model = select_git_dashboard_commit_file(&mut runtime, &changed).await;
        let changed_document = changed_model.detail_document.unwrap();
        assert!(changed_document
            .lines
            .iter()
            .any(|line| line.kind == "removed" && line.text == "before"));
        assert!(changed_document
            .lines
            .iter()
            .any(|line| line.kind == "added" && line.text == "after"));

        let removed = model
            .rows
            .iter()
            .find(|row| row.id == "commit:removed.rs")
            .unwrap()
            .clone();
        let removed_model = select_git_dashboard_commit_file(&mut runtime, &removed).await;
        assert!(removed_model
            .detail_document
            .unwrap()
            .lines
            .iter()
            .any(|line| line.kind == "removed" && line.text == "deleted contents"));

        let status_before = Command::new("git")
            .args(["status", "--porcelain=v1", "-z"])
            .current_dir(root)
            .output()
            .unwrap()
            .stdout;
        for action in ["s", "u", "x", "S", "U", "X", "c"] {
            runtime
                .notify(
                    "workspace:event:git-dashboard",
                    serde_json::json!({
                        "action": action,
                        "focus": "rows",
                        "row": changed,
                    }),
                )
                .await
                .unwrap();
        }
        pump_process_events(&mut runtime).await.unwrap();
        let status_after = Command::new("git")
            .args(["status", "--porcelain=v1", "-z"])
            .current_dir(root)
            .output()
            .unwrap()
            .stdout;
        assert_eq!(status_after, status_before);

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "q", "focus": "rows", "row": removed }),
            )
            .await
            .unwrap();
        let restored = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model
                    .rows
                    .iter()
                    .any(|row| row.id == "untracked:pending.rs")
            },
            "leaving commit view did not restore the working-tree dashboard",
        )
        .await;
        assert!(restored
            .rows
            .iter()
            .all(|row| !row.id.starts_with("commit:")));
        assert!(restored.actions.iter().any(|action| action.hint.id == "s"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn git_diff_range_lists_files_and_previews_a_side_without_changing_status() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        let commit = |subject: &str| {
            git(&[
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                subject,
            ]);
        };
        git(&["init", "-q", "-b", "main"]);
        fs::write(root.join("notes.txt"), "alpha\nbeta\n").unwrap();
        git(&["add", "notes.txt"]);
        fs::write(root.join("z.txt"), "alpha\nBETA\n").unwrap();
        git(&["add", "z.txt"]);
        commit("base");
        fs::write(root.join("notes.txt"), "alpha\nBETA\n").unwrap();
        git(&["add", "notes.txt"]);
        commit("head");

        // Hold only the blob read. The diff for a new selection can finish
        // before it, without relying on the scheduler or Git's speed.
        let wrapper = root.join(".git/git-wrapper");
        crate::test_program::write_program(&wrapper, "#!/bin/sh\nif [ \"$1\" = cat-file ]; then\n  while [ -f .git/hold ]; do sleep 0.01; done\nfi\nexec git \"$@\"\n");
        let source = include_str!("../../plugins/git.lua").replace(
            "M.program = \"git\"",
            &format!("M.program = {:?}", wrapper.to_str().unwrap()),
        );
        let mut runtime = load_git_runtime_source(root, &source, wrapper.to_str().unwrap()).await;
        runtime
            .execute_command("GitDiff HEAD~1 HEAD -- notes.txt")
            .await
            .unwrap();
        let model = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model.paired_columns
                    && model.rows.iter().any(|row| row.id == "range:notes.txt")
                    && model.detail_document.as_ref().is_some_and(|document| {
                        document.path == "notes.txt"
                            && document
                                .lines
                                .iter()
                                .any(|line| line.kind == "removed" && line.text == "beta")
                            && document
                                .lines
                                .iter()
                                .any(|line| line.kind == "added" && line.text == "BETA")
                    })
            },
            "GitDiff did not render the range file list and diff",
        )
        .await;
        assert!(model
            .header
            .iter()
            .any(|segment| segment.text.contains("HEAD~1 HEAD")));
        assert!(model.actions.iter().any(|action| action.hint.id == "p"));
        assert!(model.actions.iter().all(|action| action.hint.id != "s"));

        let porcelain = || {
            Command::new("git")
                .args(["status", "--porcelain=v1", "-z"])
                .current_dir(root)
                .output()
                .unwrap()
                .stdout
        };
        let status_before = porcelain();
        runtime
            .notify(
                "workspace:event:git-dashboard",
                json!({ "action": "v", "focus": "detail", "row": null }),
            )
            .await
            .unwrap();
        pump_process_events(&mut runtime).await.unwrap();
        assert_eq!(porcelain(), status_before, "v changed the worktree");

        runtime
            .notify(
                "workspace:event:git-dashboard",
                json!({
                    "action": "p",
                    "focus": "detail",
                    "detail_side": "before",
                    "detail_layout": "paired",
                    "detail_line": { "kind": "removed", "old_line": 2, "text": "beta" },
                    "row": null,
                }),
            )
            .await
            .unwrap();
        let preview = wait_for_git_preview(&mut runtime).await;
        assert_eq!(preview.text, "alpha\nbeta\n");
        assert_eq!(preview.side.as_deref(), Some("before"));
        assert!(preview.name.starts_with("[Git before] notes.txt@"));
        assert_eq!(preview.syntax.as_deref(), Some("notes.txt"));
        assert_eq!(porcelain(), status_before, "preview changed the worktree");

        runtime
            .notify(
                "workspace:event:git-dashboard",
                json!({ "action": "q", "focus": "rows", "row": null }),
            )
            .await
            .unwrap();
        let restored = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                !model.paired_columns
                    && model.rows.iter().all(|row| !row.id.starts_with("range:"))
                    && model.actions.iter().any(|action| action.hint.id == "s")
            },
            "leaving the range did not restore the working-tree dashboard",
        )
        .await;
        assert!(restored.rows.iter().any(|row| row.id == "clean"
            || row
                .segments
                .iter()
                .any(|segment| segment.text.contains("clean"))));

        fs::write(root.join("notes.txt"), "alpha\nBETA\ngamma\n").unwrap();
        fs::write(root.join("z.txt"), "alpha\nBETA\nother file\n").unwrap();
        runtime.execute_command("GitDiff working").await.unwrap();
        let model = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model.paired_columns
                    && model.rows.iter().any(|row| row.id == "range:notes.txt")
                    && model.detail_document.as_ref().is_some_and(|document| {
                        document
                            .lines
                            .iter()
                            .any(|line| line.kind == "added" && line.text == "gamma")
                    })
            },
            "GitDiff working did not render the worktree change",
        )
        .await;
        let status_during = porcelain();
        let index = git(&["ls-files", "--stage", "-z"]).stdout;
        fs::write(root.join(".git/hold"), "").unwrap();
        runtime
            .notify(
                "workspace:event:git-dashboard",
                json!({
                    "action": "p",
                    "focus": "detail",
                    "detail_side": "after",
                    "detail_layout": "unified",
                    "detail_line": { "kind": "added", "new_line": 3, "text": "gamma" },
                    "row": null,
                }),
            )
            .await
            .unwrap();
        let other = model
            .rows
            .iter()
            .find(|row| row.id == "range:z.txt")
            .unwrap();
        runtime
            .notify(
                "workspace:event:git-dashboard",
                json!({
                    "action": "down", "focus":"rows", "row":other
                }),
            )
            .await
            .unwrap();
        let timer = runtime.lua_state("git")["detail_timer"].clone();
        runtime
            .notify("timeout:callback", json!({"timer_id":timer}))
            .await
            .unwrap();
        wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model.detail_document.as_ref().is_some_and(|doc| {
                    doc.path == "z.txt" && doc.lines.iter().any(|l| l.text == "other file")
                })
            },
            "second diff did not finish while the first preview was held",
        )
        .await;
        fs::remove_file(root.join(".git/hold")).unwrap();
        let after = wait_for_git_preview(&mut runtime).await;
        assert_eq!(after.text, "alpha\nBETA\ngamma\n");
        assert_eq!(git(&["ls-files", "--stage", "-z"]).stdout, index);
        assert_eq!(
            fs::read(root.join("notes.txt")).unwrap(),
            after.text.as_bytes()
        );
        assert_eq!(after.side.as_deref(), Some("after"));
        assert!(after.name.starts_with("[Git after] notes.txt@"));
        assert_eq!(
            porcelain(),
            status_during,
            "worktree preview changed git status"
        );
    }

    #[cfg(not(windows))]
    struct OpenedGitPreview {
        text: String,
        side: Option<String>,
        name: String,
        syntax: Option<String>,
    }

    #[cfg(not(windows))]
    async fn wait_for_git_preview(runtime: &mut Runtime) -> OpenedGitPreview {
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::OpenReadonlySplit {
                    text,
                    side,
                    name,
                    syntax,
                    ..
                } = request
                {
                    return OpenedGitPreview {
                        text,
                        side,
                        name,
                        syntax,
                    };
                }
            }
            assert!(Instant::now() < deadline, "read-only preview did not open");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_commit_view_includes_root_commit_files() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("root-file.rs"), "initial commit contents\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "root-file.rs"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "root commit changes",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        wait_for_git_dashboard_model(
            &mut runtime,
            |model| model.rows.iter().any(|row| row.id == "clean"),
            "clean working-tree dashboard did not open",
        )
        .await;
        open_git_dashboard_commit(&mut runtime, "root commit changes").await;
        let model = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model.rows.iter().any(|row| row.id == "commit:root-file.rs")
                    && model.detail_document.is_some()
            },
            "root commit file and structured diff did not render",
        )
        .await;
        assert!(model
            .detail_document
            .unwrap()
            .lines
            .iter()
            .any(|line| line.kind == "added" && line.text == "initial commit contents"));
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_commit_view_compares_merge_commits_with_the_first_parent() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let commit = |subject: &str| {
            git(&[
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                subject,
            ]);
        };

        git(&["init", "-q", "-b", "main"]);
        fs::write(root.join("base.rs"), "shared history\n").unwrap();
        git(&["add", "."]);
        commit("shared baseline");
        git(&["switch", "-qc", "side"]);
        fs::write(root.join("side.rs"), "merged branch contents\n").unwrap();
        git(&["add", "."]);
        commit("side change");
        git(&["switch", "-q", "main"]);
        fs::write(root.join("main.rs"), "first parent contents\n").unwrap();
        git(&["add", "."]);
        commit("main change");
        git(&[
            "-c",
            "user.name=Red Test",
            "-c",
            "user.email=red@example.test",
            "-c",
            "commit.gpgsign=false",
            "merge",
            "--no-ff",
            "-qm",
            "merge side changes",
            "side",
        ]);

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        wait_for_git_dashboard_model(
            &mut runtime,
            |model| model.rows.iter().any(|row| row.id == "clean"),
            "clean merge working-tree dashboard did not open",
        )
        .await;
        open_git_dashboard_commit(&mut runtime, "merge side changes").await;
        let model = wait_for_git_dashboard_model(
            &mut runtime,
            |model| {
                model.rows.iter().any(|row| row.id == "commit:side.rs")
                    && model.detail_document.is_some()
            },
            "merge commit did not show changes relative to its first parent",
        )
        .await;
        assert!(model.rows.iter().all(|row| row.id != "commit:main.rs"));
        assert!(model
            .detail_document
            .unwrap()
            .lines
            .iter()
            .any(|line| line.kind == "added" && line.text == "merged branch contents"));
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_push_previews_outgoing_commits_cancels_safely_and_reports_success() {
        drain_requests();
        let remote = tempfile::tempdir().unwrap();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .current_dir(remote.path())
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        for args in [
            vec!["config", "user.name", "Red Tests"],
            vec!["config", "user.email", "red@example.com"],
            vec!["remote", "add", "origin", remote.path().to_str().unwrap()],
        ] {
            assert!(Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap()
                .success());
        }
        fs::write(root.join("tracked.txt"), "one\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["commit", "-qm", "feat: initial"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["push", "-qu", "origin", "main"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let remote_before = Command::new("git")
            .args(["rev-parse", "refs/heads/main"])
            .current_dir(remote.path())
            .output()
            .unwrap()
            .stdout;
        fs::write(root.join("tracked.txt"), "one\ntwo\n").unwrap();
        assert!(Command::new("git")
            .args(["commit", "-qam", "feat: add second line"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut ahead = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    ahead = model
                        .header
                        .iter()
                        .any(|segment| segment.text.contains("↑1"));
                }
            }
            if ahead {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Git status did not report one outgoing commit"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let open_push_confirmation = async |runtime: &mut Runtime, action: &str| {
            runtime
                .notify(
                    "workspace:event:git-dashboard",
                    serde_json::json!({ "action": action, "row": null }),
                )
                .await
                .unwrap();
            let deadline = Instant::now() + GIT_WAIT;
            loop {
                pump_process_events(runtime).await.unwrap();
                while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                    if let PluginRequest::OpenCallbackConfirmation {
                        handle,
                        title,
                        options,
                        ..
                    } = request
                    {
                        assert_eq!(title, "Push changes");
                        assert_eq!(options.accept_label.as_deref(), Some("Push"));
                        assert_eq!(options.cancel_label.as_deref(), Some("Cancel"));
                        let text = options
                            .rows
                            .iter()
                            .flatten()
                            .map(|segment| segment.text.as_str())
                            .collect::<String>();
                        assert!(text.contains("main  →  origin/main"));
                        assert!(text.contains("1 outgoing commit"));
                        assert!(text.contains("feat: add second line"));
                        return handle;
                    }
                }
                assert!(Instant::now() < deadline, "push confirmation did not open");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };

        let cancel_handle = open_push_confirmation(&mut runtime, "y").await;
        runtime
            .notify_picker(cancel_handle, PickerCallback::Cancelled)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let remote_after_cancel = Command::new("git")
            .args(["rev-parse", "refs/heads/main"])
            .current_dir(remote.path())
            .output()
            .unwrap()
            .stdout;
        assert_eq!(remote_after_cancel, remote_before);

        let accept_handle = open_push_confirmation(&mut runtime, "p").await;
        let accept = serde_json::from_value(serde_json::json!({
            "id": "accept",
            "label": "Push",
        }))
        .unwrap();
        runtime
            .notify_picker(accept_handle, PickerCallback::Selected(accept))
            .unwrap();
        let mut created = false;
        let mut busy = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            match request {
                PluginRequest::CreateOverlay { id, .. } if id == "git-push-progress" => {
                    created = true;
                }
                PluginRequest::UpdateOverlayBusy { id, busy: value }
                    if id == "git-push-progress" && value =>
                {
                    busy = true;
                }
                _ => {}
            }
        }
        assert!(created && busy, "push should start with a busy overlay");

        let deadline = Instant::now() + GIT_WAIT;
        let mut succeeded = false;
        while !succeeded {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::UpdateOverlay { id, lines }
                        if id == "git-push-progress"
                            && lines
                                .iter()
                                .any(|(line, _)| line.contains("✓ Pushed 1 commit")) =>
                    {
                        succeeded = true;
                    }
                    _ => {}
                }
            }
            assert!(Instant::now() < deadline, "push did not report success");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let local_head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
            .unwrap()
            .stdout;
        let remote_head = Command::new("git")
            .args(["rev-parse", "refs/heads/main"])
            .current_dir(remote.path())
            .output()
            .unwrap()
            .stdout;
        assert_eq!(remote_head, local_head);

        assert!(Command::new("git")
            .args(["branch", "--unset-upstream"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("tracked.txt"), "one\ntwo\nthree\n").unwrap();
        assert!(Command::new("git")
            .args(["commit", "-qam", "feat: add third line"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "r", "row": null }),
            )
            .await
            .unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut without_upstream = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    without_upstream = !model
                        .header
                        .iter()
                        .any(|segment| segment.text.contains("origin/main"));
                }
            }
            if without_upstream {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Git status retained a removed upstream"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "p", "row": null }),
            )
            .await
            .unwrap();
        let (remote_handle, origin_item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                handle,
                title,
                items,
                ..
            } => {
                assert_eq!(title.as_deref(), Some("Set upstream"));
                let origin = items
                    .into_iter()
                    .find(|item| item.id == "origin")
                    .expect("origin remote choice");
                (handle, origin)
            }
            _ => panic!("expected set-upstream picker"),
        };
        runtime
            .notify_picker(remote_handle, PickerCallback::Selected(origin_item))
            .unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        let set_upstream_handle = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut found = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::OpenCallbackConfirmation {
                    handle, options, ..
                } = request
                {
                    let text = options
                        .rows
                        .iter()
                        .flatten()
                        .map(|segment| segment.text.as_str())
                        .collect::<String>();
                    assert!(text.contains("main  →  origin/main"));
                    assert!(text.contains("feat: add third line"));
                    found = Some(handle);
                }
            }
            if let Some(handle) = found {
                break handle;
            }
            assert!(
                Instant::now() < deadline,
                "set-upstream confirmation did not open"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let accept = serde_json::from_value(serde_json::json!({
            "id": "accept",
            "label": "Push",
        }))
        .unwrap();
        runtime
            .notify_picker(set_upstream_handle, PickerCallback::Selected(accept))
            .unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut done = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateOverlay { id, lines } = request {
                    done = id == "git-push-progress"
                        && lines
                            .iter()
                            .any(|(line, _)| line.contains("✓ Pushed 1 commit"));
                }
            }
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "set-upstream push did not complete"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let upstream = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(upstream.status.success());
        assert_eq!(
            String::from_utf8_lossy(&upstream.stdout).trim(),
            "origin/main"
        );
    }

    /// Answers the next request for editor information with one active buffer.
    #[cfg(not(windows))]
    async fn resolve_active_buffer(runtime: &mut Runtime, id: u64) {
        let request_id = loop {
            if let PluginRequest::EditorInfo(request_id) = ACTION_DISPATCHER.recv_request() {
                break request_id;
            }
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({ "buffers": [{ "id": id, "active": true }] }),
            )
            .await
            .unwrap();
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_generated_commit_reports_failure_retry_and_success() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("base.txt"), "base\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "base.txt"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "commit",
                "-qm",
                "feat(core): establish repository style",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["config", "user.name", "Red Test"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["config", "user.email", "red@example.test"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["config", "commit.gpgsign", "false"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("staged.txt"), "hello\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "staged.txt"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut staged_visible = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    staged_visible = model.rows.iter().any(|row| row.id == "staged:staged.txt");
                }
            }
            if staged_visible {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "staged Git status did not render"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "c", "row": null }),
            )
            .await
            .unwrap();
        let (picker, generate) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                handle,
                title,
                items,
                ..
            } => {
                assert_eq!(title.as_deref(), Some("Commit"));
                assert_eq!(items.first().map(|item| item.id.as_str()), Some("generate"));
                assert_eq!(
                    items.first().map(|item| item.label.as_str()),
                    Some("Generate message")
                );
                assert!(items.iter().any(|item| item.id == "create"));
                let generate = items
                    .into_iter()
                    .find(|item| item.id == "generate")
                    .expect("commit picker should contain generated message");
                (handle, generate)
            }
            _ => panic!("expected the commit picker"),
        };
        runtime
            .notify_picker(picker, PickerCallback::Selected(generate))
            .unwrap();
        let mut generation_progress = false;
        let request_id = loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::UpdateOverlayBusy { id, busy }
                    if id == "git-operation-progress" && busy =>
                {
                    generation_progress = true;
                }
                PluginRequest::GetEditorState { request_id } => break request_id,
                _ => {}
            }
        };
        assert!(
            generation_progress,
            "commit generation should show progress"
        );
        let editor_snapshot = serde_json::json!({
            "version": 1,
            "cwd": root.display().to_string(),
            "saved_at": 1,
            "buffers": [{
                "index": 0,
                "path": root.join("base.txt").display().to_string(),
                "dirty": false,
                "cursor": { "x": 0, "y": 0 },
                "viewport_top": 0
            }],
            "current_buffer_index": 0,
            "window_layout": {
                "active_window_id": 0,
                "root": {
                    "kind": "window",
                    "buffer_index": 0,
                    "vtop": 0,
                    "vleft": 0,
                    "cx": 0,
                    "cy": 0,
                    "vx": 0
                }
            }
        });
        runtime
            .resolve_request(request_id, editor_snapshot.clone())
            .await
            .unwrap();

        let deadline = Instant::now() + GIT_WAIT;
        let generation_request = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut generation_request = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::GenerateCommitMessage {
                    request_id,
                    cwd,
                    branch,
                    staged_diff,
                    recent_commits,
                } = request
                {
                    assert_eq!(cwd.canonicalize().unwrap(), root.canonicalize().unwrap());
                    assert!(branch == "master" || branch == "main");
                    assert!(staged_diff.contains("staged.txt"));
                    assert!(staged_diff.contains("+hello"));
                    assert!(recent_commits.contains("feat(core): establish repository style"));
                    generation_request = Some(request_id);
                }
            }
            if let Some(request_id) = generation_request {
                break request_id;
            }
            assert!(
                Instant::now() < deadline,
                "commit message generation was not requested"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        runtime
            .resolve_request(
                generation_request,
                serde_json::json!({
                    "message": "feat(git): describe staged files",
                    "error": ""
                }),
            )
            .await
            .unwrap();

        let deadline = Instant::now() + GIT_WAIT;
        let scratch_request = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut scratch = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::OpenScratchBuffer {
                    request_id,
                    name,
                    text,
                    syntax,
                    submit_command,
                    cancel_command,
                    ..
                } = request
                {
                    scratch = Some((
                        request_id,
                        name,
                        text,
                        syntax,
                        submit_command,
                        cancel_command,
                    ));
                }
            }
            if let Some((request_id, name, text, syntax, submit, cancel)) = scratch {
                assert_eq!(name, "[Git Commit].gitcommit");
                assert_eq!(syntax.as_deref(), Some("gitcommit"));
                assert_eq!(submit.as_deref(), Some("GitSubmitMessage"));
                assert_eq!(cancel.as_deref(), Some("GitCancelMessage"));
                assert!(text.starts_with("feat(git): describe staged files\n\n#"));
                assert!(text.contains("# --- Red commit context"));
                assert!(text.contains("# Changes to be committed:"));
                assert!(text.contains("staged.txt"));
                assert!(text.contains("# Staged diff:"));
                assert!(text.contains("# +hello"));
                break request_id;
            }
            assert!(
                Instant::now() < deadline,
                "commit scratch buffer did not open"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        runtime
            .resolve_request(scratch_request, serde_json::json!({ "buffer_index": 7 }))
            .await
            .unwrap();
        resolve_active_buffer(&mut runtime, 70).await;

        let hook = root.join(".git/hooks/pre-commit");
        crate::test_program::write_program(
            &hook,
            "#!/bin/sh\necho blocked by commit feedback test >&2\nexit 1\n",
        );

        // Force the stdin writer to observe the hook's early rejection instead
        // of relying on whether a short message fits in the pipe before Git exits.
        let rejected_message = format!(
            "feat(git): describe staged files\n\n{}\n",
            "commit feedback regression ".repeat(8192)
        );
        runtime.execute_command("GitSubmitMessage").await.unwrap();
        let buffer_text_request = loop {
            if let PluginRequest::GetBufferText { request_id, .. } =
                ACTION_DISPATCHER.recv_request()
            {
                break request_id;
            }
        };
        runtime
            .resolve_request(
                buffer_text_request,
                serde_json::json!({ "text": rejected_message }),
            )
            .await
            .unwrap();
        resolve_active_buffer(&mut runtime, 70).await;

        let deadline = Instant::now() + GIT_WAIT;
        let mut failure_reported = false;
        let mut failure_overlay = false;
        let mut commit_started = false;
        let mut commit_busy = false;
        let mut retry_requested = false;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::CloseScratchBuffer { buffer_index, .. } => {
                        assert_eq!(buffer_index, 7);
                    }
                    PluginRequest::RestoreEditorState { request_id, .. } => {
                        runtime
                            .resolve_request(
                                request_id,
                                serde_json::json!({ "restored": true, "warnings": [] }),
                            )
                            .await
                            .unwrap();
                    }
                    PluginRequest::Action(Action::Print(message))
                        if message.starts_with("Git commit failed:") =>
                    {
                        assert_eq!(
                            message,
                            "Git commit failed: blocked by commit feedback test"
                        );
                        failure_reported = true;
                    }
                    PluginRequest::CreateOverlay { id, .. } if id == "git-operation-progress" => {
                        commit_started = true;
                    }
                    PluginRequest::UpdateOverlayBusy { id, busy }
                        if id == "git-operation-progress" && busy =>
                    {
                        commit_busy = true;
                    }
                    PluginRequest::UpdateOverlay { id, lines }
                        if id == "git-operation-progress"
                            && lines.iter().any(|(line, _)| {
                                line == "Git commit failed: blocked by commit feedback test"
                            }) =>
                    {
                        failure_overlay = true;
                    }
                    PluginRequest::GetEditorState { request_id } => {
                        runtime
                            .resolve_request(request_id, editor_snapshot.clone())
                            .await
                            .unwrap();
                        retry_requested = true;
                    }
                    _ => {}
                }
            }
            if failure_reported
                && failure_overlay
                && commit_started
                && commit_busy
                && retry_requested
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "commit failure was not reported: printed={failure_reported} overlay={failure_overlay} started={commit_started} busy={commit_busy} retry={retry_requested}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let deadline = Instant::now() + GIT_WAIT;
        let retry_scratch = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut scratch = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::OpenScratchBuffer {
                    request_id,
                    text,
                    submit_command,
                    ..
                } = request
                {
                    scratch = Some((request_id, text, submit_command));
                }
            }
            if let Some((request_id, text, submit)) = scratch {
                assert_eq!(submit.as_deref(), Some("GitSubmitMessage"));
                assert!(text.starts_with(rejected_message.trim_end()));
                break request_id;
            }
            assert!(
                Instant::now() < deadline,
                "failed commit message was not reopened for retry"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        runtime
            .resolve_request(retry_scratch, serde_json::json!({ "buffer_index": 8 }))
            .await
            .unwrap();
        resolve_active_buffer(&mut runtime, 80).await;
        fs::remove_file(hook).unwrap();

        runtime.execute_command("GitSubmitMessage").await.unwrap();
        let buffer_text_request = loop {
            if let PluginRequest::GetBufferText { request_id, .. } =
                ACTION_DISPATCHER.recv_request()
            {
                break request_id;
            }
        };
        runtime
            .resolve_request(
                buffer_text_request,
                serde_json::json!({ "text": "feat(git): describe staged files\n" }),
            )
            .await
            .unwrap();
        resolve_active_buffer(&mut runtime, 80).await;

        let deadline = Instant::now() + GIT_WAIT;
        let mut restored = false;
        let mut success_overlay = false;
        let success = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut success = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::CloseScratchBuffer { buffer_index, .. } => {
                        assert_eq!(buffer_index, 8);
                    }
                    PluginRequest::RestoreEditorState { request_id, .. } => {
                        runtime
                            .resolve_request(
                                request_id,
                                serde_json::json!({ "restored": true, "warnings": [] }),
                            )
                            .await
                            .unwrap();
                        restored = true;
                    }
                    PluginRequest::Action(Action::Print(message))
                        if message == "✓ Commit created successfully" =>
                    {
                        success = true;
                    }
                    PluginRequest::UpdateOverlay { id, lines }
                        if id == "git-operation-progress"
                            && lines
                                .iter()
                                .any(|(line, _)| line == "✓ Commit created successfully") =>
                    {
                        success_overlay = true;
                    }
                    _ => {}
                }
            }
            if success {
                break true;
            }
            assert!(Instant::now() < deadline, "commit success was not reported");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(success);
        assert!(success_overlay);
        assert!(restored);
        assert_eq!(
            String::from_utf8(
                Command::new("git")
                    .args(["log", "-1", "--format=%s"])
                    .current_dir(root)
                    .output()
                    .unwrap()
                    .stdout
            )
            .unwrap()
            .trim(),
            "feat(git): describe staged files"
        );

        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut rendered = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if matches!(request, PluginRequest::UpdateWorkspace { .. }) {
                    rendered = true;
                }
            }
            if rendered {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Git dashboard did not reopen for amend"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "c", "row": null }),
            )
            .await
            .unwrap();
        let (commit_picker, no_edit) = loop {
            if let PluginRequest::OpenCallbackPicker {
                handle,
                title,
                items,
                ..
            } = ACTION_DISPATCHER.recv_request()
            {
                if title.as_deref() == Some("Commit") {
                    let no_edit = items
                        .into_iter()
                        .find(|item| item.id == "no-edit")
                        .expect("commit picker should contain amend without editing");
                    break (handle, no_edit);
                }
            }
        };
        runtime
            .notify_picker(commit_picker, PickerCallback::Selected(no_edit))
            .unwrap();
        let confirmation = loop {
            if let PluginRequest::OpenCallbackConfirmation {
                handle,
                title,
                options,
                ..
            } = ACTION_DISPATCHER.recv_request()
            {
                assert_eq!(title, "Amend commit");
                assert_eq!(options.accept_label.as_deref(), Some("Amend commit"));
                assert!(!options.destructive);
                break handle;
            }
        };
        let accept = serde_json::from_value(serde_json::json!({
            "id": "accept",
            "label": "Amend commit",
        }))
        .unwrap();
        runtime
            .notify_picker(confirmation, PickerCallback::Selected(accept))
            .unwrap();

        let mut amend_started = false;
        let mut amend_busy = false;
        let mut amend_succeeded = false;
        let mut amend_messages = Vec::new();
        let amend_result = tokio::time::timeout(GIT_WAIT, async {
            while !amend_started || !amend_busy || !amend_succeeded {
                pump_process_events(&mut runtime).await.unwrap();
                while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                    match request {
                        PluginRequest::UpdateOverlayBusy { id, busy }
                            if id == "git-operation-progress" && busy =>
                        {
                            amend_busy = true;
                        }
                        PluginRequest::UpdateOverlay { id, lines }
                            if id == "git-operation-progress" =>
                        {
                            for (line, _) in lines {
                                amend_started |= line == "Amending commit…";
                                amend_succeeded |= line == "✓ Commit amended successfully";
                                assert!(
                                    !line.starts_with("Git commit failed:"),
                                    "amend failed: {line}"
                                );
                                amend_messages.push(line);
                            }
                        }
                        PluginRequest::Action(Action::Print(message)) => {
                            amend_messages.push(message);
                        }
                        _ => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            amend_result.is_ok(),
            "amend progress was not reported: started={amend_started} busy={amend_busy} succeeded={amend_succeeded} messages={amend_messages:?}"
        );
        assert_eq!(
            String::from_utf8(
                Command::new("git")
                    .args(["rev-list", "--count", "HEAD"])
                    .current_dir(root)
                    .output()
                    .unwrap()
                    .stdout
            )
            .unwrap()
            .trim(),
            "2"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_user_operations_report_success_failure_and_cleanup() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("tracked.txt"), "one\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "commit",
                "-qm",
                "feat: initial",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut rendered = false;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if matches!(request, PluginRequest::UpdateWorkspace { .. }) {
                    rendered = true;
                }
            }
            if rendered {
                break;
            }
            assert!(Instant::now() < deadline, "Git dashboard did not render");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "f", "row": null }),
            )
            .await
            .unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        let mut fetch_succeeded = false;
        let mut fetch_stopped_busy = false;
        while !fetch_succeeded || !fetch_stopped_busy {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::UpdateOverlay { id, lines }
                        if id == "git-operation-progress"
                            && lines.iter().any(|(line, _)| line == "✓ Fetch completed") =>
                    {
                        fetch_succeeded = true;
                    }
                    PluginRequest::UpdateOverlayBusy { id, busy }
                        if id == "git-operation-progress" && !busy =>
                    {
                        fetch_stopped_busy = true;
                    }
                    _ => {}
                }
            }
            assert!(Instant::now() < deadline, "fetch success was not reported");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "P", "row": null }),
            )
            .await
            .unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        let mut pull_failed = false;
        while !pull_failed {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateOverlay { id, lines } = request {
                    if id == "git-operation-progress"
                        && lines
                            .iter()
                            .any(|(line, _)| line.starts_with("Git operation failed:"))
                    {
                        pull_failed = true;
                    }
                }
            }
            assert!(Instant::now() < deadline, "pull failure was not reported");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        runtime.deactivate_all().await.unwrap();
        let mut removed = false;
        while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
            if let PluginRequest::RemoveOverlay { id } = request {
                if id == "git-operation-progress" {
                    removed = true;
                }
            }
        }
        assert!(
            removed,
            "Git operation overlay was not removed on deactivation"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_renders_untracked_file_contents() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(
            root.join("new-file.txt"),
            "first new line\nsecond new line\n",
        )
        .unwrap();

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        let document = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut document = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    if let Some(detail) = model.detail_document {
                        document = Some(detail);
                    }
                }
            }
            if let Some(document) = document {
                break document;
            }
            assert!(
                Instant::now() < deadline,
                "untracked file contents did not render"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(document.path, "new-file.txt");
        let added = document
            .lines
            .iter()
            .filter(|line| line.kind == "added")
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(added, ["first new line", "second new line"]);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_reopens_with_unchanged_status() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("new-file.txt"), "new contents\n").unwrap();

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let wait_for_row = async |runtime: &mut Runtime, failure: &str| {
            let deadline = Instant::now() + GIT_WAIT;
            loop {
                pump_process_events(runtime).await.unwrap();
                let mut found = false;
                while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                    if let PluginRequest::UpdateWorkspace { model, .. } = request {
                        found = model
                            .rows
                            .iter()
                            .any(|row| row.id == "untracked:new-file.txt");
                    }
                }
                if found {
                    break;
                }
                assert!(Instant::now() < deadline, "{failure}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        wait_for_row(&mut runtime, "first Git dashboard did not render").await;

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "q", "row": null }),
            )
            .await
            .unwrap();
        drain_requests();
        runtime.execute_command("GitDashboard").await.unwrap();
        wait_for_row(
            &mut runtime,
            "reopened Git dashboard did not restore unchanged status",
        )
        .await;
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_reports_failed_row_actions() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("new-file.txt"), "new contents\n").unwrap();

        let mut runtime = load_git_runtime(root).await;
        fs::write(root.join(".git/index.lock"), "").unwrap();
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({
                    "action": "s",
                    "focus": "rows",
                    "row": {
                        "id": "untracked:new-file.txt",
                        "selectable": true,
                        "depth": 1,
                        "path": "new-file.txt",
                        "segments": [],
                        "right_segments": [],
                        "data": {
                            "section": "untracked",
                            "path": "new-file.txt",
                            "entry": null
                        }
                    }
                }),
            )
            .await
            .unwrap();

        let deadline = Instant::now() + GIT_WAIT;
        let error = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut error = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::Action(Action::Print(message)) = request {
                    error = Some(message);
                }
            }
            if let Some(error) = error {
                break error;
            }
            assert!(
                Instant::now() < deadline,
                "failed Git row action did not report its error"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(
            error.contains("index.lock"),
            "unexpected Git error: {error}"
        );
        assert!(Command::new("git")
            .args(["status", "--short"])
            .current_dir(root)
            .output()
            .unwrap()
            .stdout
            .starts_with(b"?? new-file.txt"));
    }

    /// Opens the dashboard on a two-hunk change and returns its first added line.
    #[cfg(not(windows))]
    async fn open_dashboard_on_changed_line(
        root: &Path,
    ) -> (
        Runtime,
        crate::plugin::workspace::WorkspaceRow,
        crate::plugin::workspace::WorkspaceDocumentLine,
    ) {
        drain_requests();
        let file = root.join("tracked.rs");
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(&file, "one\ntwo\nthree\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "tracked.rs"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "commit",
                "-qm",
                "initial",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(&file, "ONE\ntwo\nTHREE\n").unwrap();

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        let selected_row = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut selected = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    selected = model
                        .rows
                        .into_iter()
                        .find(|row| row.id == "unstaged:tracked.rs");
                }
            }
            if let Some(row) = selected {
                break row;
            }
            assert!(Instant::now() < deadline, "Git status row did not appear");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({
                    "action": "down",
                    "focus": "rows",
                    "row": selected_row,
                }),
            )
            .await
            .unwrap();

        let deadline = Instant::now() + GIT_WAIT;
        let selected_line = loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut selected = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    selected = model.detail_document.and_then(|document| {
                        document
                            .lines
                            .into_iter()
                            .find(|line| line.kind == "added" && line.text == "ONE")
                    });
                }
            }
            if let Some(line) = selected {
                break line;
            }
            assert!(
                Instant::now() < deadline,
                "structured Git diff did not appear"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        (runtime, selected_row, selected_line)
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_discards_a_selected_line_only_after_confirmation() {
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let file = root.join("tracked.rs");
        let (mut runtime, row, line) = open_dashboard_on_changed_line(root).await;
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({
                    "action": "X",
                    "focus": "detail",
                    "detail_index": 0,
                    "detail_line": line,
                    "detail_selection": null,
                    "row": row,
                }),
            )
            .await
            .unwrap();
        let handle = loop {
            if let PluginRequest::OpenCallbackConfirmation {
                handle,
                title,
                message,
                options,
                ..
            } = ACTION_DISPATCHER.recv_request()
            {
                assert_eq!(title, "Discard changes");
                assert!(message.contains("tracked.rs"));
                assert_eq!(options.accept_label.as_deref(), Some("Discard changes"));
                assert!(options.destructive);
                break handle;
            }
        };
        assert_eq!(fs::read_to_string(&file).unwrap(), "ONE\ntwo\nTHREE\n");

        let accept = serde_json::from_value(serde_json::json!({
            "id": "accept",
            "label": "Accept",
        }))
        .unwrap();
        runtime
            .notify_picker(handle, PickerCallback::Selected(accept))
            .unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        // Git replaces the file, so for a moment there may be none to read.
        while fs::read_to_string(&file).ok().as_deref() != Some("one\ntwo\nthree\n") {
            pump_process_events(&mut runtime).await.unwrap();
            drain_requests();
            assert!(
                Instant::now() < deadline,
                "confirmed hunk was not discarded"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_worktree_add_asks_for_a_branch_or_detached_head() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let mut runtime = load_git_runtime(root).await;
        drain_requests();
        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "w", "row": null }),
            )
            .await
            .unwrap();

        let choose = |runtime: &mut Runtime, expected: &str, choice: &str| {
            let PluginRequest::OpenCallbackPicker {
                handle,
                title,
                items,
                ..
            } = ACTION_DISPATCHER.recv_request()
            else {
                panic!("expected the {expected} menu");
            };
            assert_eq!(title.as_deref(), Some(expected));
            let item = items.into_iter().find(|item| item.id == choice).unwrap();
            runtime
                .notify_picker(handle, PickerCallback::Selected(item))
                .unwrap();
        };
        choose(&mut runtime, "Worktree", "Add");
        let PluginRequest::OpenCallbackInput { handle, title, .. } =
            ACTION_DISPATCHER.recv_request()
        else {
            panic!("expected the worktree path input");
        };
        assert_eq!(title, "Worktree path");
        runtime
            .notify_composer(
                handle,
                ComposerCallback::Submitted("../detached".to_string()),
            )
            .unwrap();
        choose(&mut runtime, "New worktree", "Detached HEAD");
        drain_requests();

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({ "action": "$", "row": null }),
            )
            .await
            .unwrap();
        let PluginRequest::OpenCallbackPicker { items, .. } = ACTION_DISPATCHER.recv_request()
        else {
            panic!("expected the command log");
        };
        assert!(items
            .iter()
            .any(|item| item.label == "git worktree add --detach ../detached"));
        runtime.deactivate_all().await.unwrap();
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_renders_structured_diff_and_stages_one_selected_line() {
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let file = root.join("tracked.rs");
        let (mut runtime, selected_row, selected_line) = open_dashboard_on_changed_line(root).await;

        runtime
            .notify(
                "workspace:event:git-dashboard",
                serde_json::json!({
                    "action": "s",
                    "focus": "detail",
                    "detail_index": 0,
                    "detail_line": selected_line,
                    "detail_selection": null,
                    "row": selected_row,
                }),
            )
            .await
            .unwrap();

        let deadline = Instant::now() + GIT_WAIT;
        let staged = loop {
            pump_process_events(&mut runtime).await.unwrap();
            while ACTION_DISPATCHER.try_recv_request().is_some() {}
            let staged = Command::new("git")
                .args(["show", ":tracked.rs"])
                .current_dir(root)
                .output()
                .unwrap();
            let contents = String::from_utf8(staged.stdout).unwrap();
            if contents.contains("ONE") {
                break contents;
            }
            assert!(Instant::now() < deadline, "selected line was not staged");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(staged.contains("ONE"));
        assert!(!staged.contains("THREE"));
        assert_eq!(fs::read_to_string(file).unwrap(), "ONE\ntwo\nTHREE\n");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_dashboard_debounces_rapid_detail_selection_to_one_process() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        for name in ["first.rs", "second.rs"] {
            fs::write(root.join(name), "fn before() {}\n").unwrap();
        }
        assert!(Command::new("git")
            .args(["add", "."])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "commit",
                "-qm",
                "initial",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join("first.rs"), "fn first() {}\n").unwrap();
        fs::write(root.join("second.rs"), "fn second() {}\n").unwrap();

        let mut runtime = load_git_runtime(root).await;
        runtime.execute_command("GitDashboard").await.unwrap();
        let deadline = Instant::now() + GIT_WAIT;
        let mut rows = None;
        let (first, second) = loop {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::GetWindows { request_id } => {
                        runtime
                            .resolve_request(request_id, serde_json::json!({ "windows": [] }))
                            .await
                            .unwrap();
                    }
                    PluginRequest::UpdateWorkspace { model, .. }
                        if model.detail_document.is_some() =>
                    {
                        let first = model
                            .rows
                            .iter()
                            .find(|row| row.id == "unstaged:first.rs")
                            .cloned();
                        let second = model
                            .rows
                            .iter()
                            .find(|row| row.id == "unstaged:second.rs")
                            .cloned();
                        if let (Some(first), Some(second)) = (first, second) {
                            rows = Some((first, second));
                        }
                    }
                    _ => {}
                }
            }
            if let Some(rows) = rows.as_ref() {
                if runtime
                    .inner
                    .lock()
                    .unwrap()
                    .host
                    .process_manager
                    .active_process_count("git")
                    == 0
                {
                    break rows.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "initial Git detail did not settle"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        for index in 0..40 {
            let row = if index % 2 == 0 { &first } else { &second };
            runtime
                .notify(
                    "workspace:event:git-dashboard",
                    serde_json::json!({ "action": "down", "focus": "rows", "row": row }),
                )
                .await
                .unwrap();
        }
        assert_eq!(
            runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("git"),
            0,
            "selection changes should wait for the debounce window"
        );

        tokio::time::sleep(Duration::from_millis(70)).await;
        let callbacks = runtime.poll_timer_callbacks();
        assert!(
            !callbacks.is_empty(),
            "the final detail timer should remain"
        );
        for callback in callbacks {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify(
                        "timeout:callback",
                        serde_json::json!({ "timer_id": timer_id }),
                    )
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("git"),
            1,
            "the debounce callback should spawn one detail process"
        );

        let deadline = Instant::now() + GIT_WAIT;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            let mut selected_path = None;
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                if let PluginRequest::UpdateWorkspace { model, .. } = request {
                    selected_path = model.detail_document.map(|document| document.path);
                }
            }
            if selected_path.as_deref() == Some("second.rs") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "debounced Git detail did not render"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_signs_deduplicate_split_windows_and_apply_staged_configuration() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let file = root.join("tracked.txt");
        let second_file = root.join("second.txt");
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let original = (0..600)
            .map(|line| format!("before {line}\n"))
            .collect::<String>();
        fs::write(&file, original).unwrap();
        fs::write(&second_file, "before\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "."])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "commit",
                "-qm",
                "initial",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let modified = (0..600)
            .map(|line| format!("after {line}\n"))
            .collect::<String>();
        fs::write(&file, modified).unwrap();
        fs::write(&second_file, "after\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "."])
            .current_dir(root)
            .status()
            .unwrap()
            .success());

        let mut runtime = Runtime::new_with_permissions(HashMap::from([(
            "git".to_string(),
            PluginPermissions {
                process: vec!["git".to_string()],
                ..PluginPermissions::default()
            },
        )]));
        runtime.load_bundled_plugin("git").await.unwrap();
        let mut cwd_request_id = None;
        let mut config_request_id = None;
        let mut info_request_id = None;
        for _ in 0..3 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::GetConfig { request_id, key } if key.as_deref() == Some("cwd") => {
                    cwd_request_id = Some(request_id);
                }
                PluginRequest::GetConfig {
                    request_id,
                    key: None,
                } => {
                    config_request_id = Some(request_id);
                }
                PluginRequest::EditorInfo(request_id) => info_request_id = Some(request_id),
                _ => panic!("unexpected plugin request"),
            }
        }
        runtime
            .resolve_request(
                cwd_request_id.unwrap(),
                serde_json::json!({ "value": root.display().to_string() }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                config_request_id.unwrap(),
                serde_json::json!({
                    "value": {
                        "executable": "red",
                        "plugin_config": {
                            "git": {
                                "staged_signs": { "change": "old" },
                                "signs_staged": { "change": "!" }
                            }
                        }
                    }
                }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                info_request_id.unwrap(),
                serde_json::json!({
                    "theme": {
                        "style": { "fg": null, "bg": null, "bold": false, "italic": false },
                        "ui_style": {
                            "muted": { "fg": null, "bg": null, "bold": false, "italic": false },
                            "popup_title": { "fg": null, "bg": null, "bold": false, "italic": false }
                        },
                        "colors": {}
                    }
                }),
            )
            .await
            .unwrap();
        runtime.execute_command("GitRefresh").await.unwrap();

        let deadline = Instant::now() + GIT_WAIT;
        let mut expected_sign_count = 0;
        let mut saw_second_sign = false;
        loop {
            pump_process_events(&mut runtime).await.unwrap();
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::GetWindows { request_id } => {
                        runtime
                            .resolve_request(
                                request_id,
                                serde_json::json!({
                                    "windows": [
                                        {
                                            "buffer_path": file.display().to_string(),
                                            "buffer_index": 7,
                                            "active": true
                                        },
                                        {
                                            "buffer_path": file.display().to_string(),
                                            "buffer_index": 7,
                                            "active": false
                                        },
                                        {
                                            "buffer_path": second_file.display().to_string(),
                                            "buffer_index": 8,
                                            "active": false
                                        }
                                    ]
                                }),
                            )
                            .await
                            .unwrap();
                    }
                    PluginRequest::SetGutterSigns { signs, .. } => {
                        expected_sign_count = signs
                            .iter()
                            .filter(|sign| {
                                sign.buffer_index == 7 && sign.text == "!" && sign.priority == 5
                            })
                            .count();
                        saw_second_sign = signs.iter().any(|sign| {
                            sign.buffer_index == 8 && sign.text == "!" && sign.priority == 5
                        });
                    }
                    _ => {}
                }
            }
            let active_process_count = runtime
                .inner
                .lock()
                .unwrap()
                .host
                .process_manager
                .active_process_count("git");
            if expected_sign_count > 0 && saw_second_sign && active_process_count == 0 {
                assert_eq!(expected_sign_count, 200);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "configured staged gutter sign was not emitted"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn git_hunk_navigation_targets_changed_lines_and_reports_boundaries() {
        drain_requests();
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let file = root.join("tracked.txt");
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let original = (1..=30)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        fs::write(&file, &original).unwrap();
        assert!(Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Red Test",
                "-c",
                "user.email=red@example.test",
                "commit",
                "-qm",
                "initial",
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let modified = original
            .replace("line 14\n", "changed 14\n")
            .replace("line 26\n", "changed 26\n");
        fs::write(&file, &modified).unwrap();

        let mut runtime = Runtime::new_with_permissions(HashMap::from([(
            "git".to_string(),
            PluginPermissions {
                process: vec!["git".to_string()],
                ..PluginPermissions::default()
            },
        )]));
        runtime.load_bundled_plugin("git").await.unwrap();
        let mut cwd_request_id = None;
        let mut config_request_id = None;
        let mut info_request_id = None;
        for _ in 0..3 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::GetConfig { request_id, key } if key.as_deref() == Some("cwd") => {
                    cwd_request_id = Some(request_id);
                }
                PluginRequest::GetConfig {
                    request_id,
                    key: None,
                } => config_request_id = Some(request_id),
                PluginRequest::EditorInfo(request_id) => info_request_id = Some(request_id),
                _ => panic!("unexpected plugin request"),
            }
        }
        runtime
            .resolve_request(
                cwd_request_id.unwrap(),
                serde_json::json!({ "value": root.display().to_string() }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                config_request_id.unwrap(),
                serde_json::json!({ "value": { "executable": "red", "plugin_config": {} } }),
            )
            .await
            .unwrap();
        runtime
            .resolve_request(
                info_request_id.unwrap(),
                serde_json::json!({
                    "theme": {
                        "style": { "fg": null, "bg": null, "bold": false, "italic": false },
                        "ui_style": {
                            "muted": { "fg": null, "bg": null, "bold": false, "italic": false },
                            "popup_title": { "fg": null, "bg": null, "bold": false, "italic": false }
                        },
                        "colors": {}
                    }
                }),
            )
            .await
            .unwrap();

        for (command, cursor_line, expected) in [
            ("GitHunkNext", 0, Ok((0, 13))),
            ("GitHunkPrevious", 29, Ok((0, 25))),
            (
                "GitHunkNext",
                -1,
                Err("warning:No more Git hunks to move to".to_string()),
            ),
            (
                "GitHunkNext",
                25,
                Err("warning:No more Git hunks to move to".to_string()),
            ),
            (
                "GitHunkPrevious",
                13,
                Err("warning:No more Git hunks to move to".to_string()),
            ),
            (
                "GitHunkStage",
                0,
                Err("warning:No Git hunk under cursor".to_string()),
            ),
            (
                "GitHunkUnstage",
                0,
                Err("warning:No Git hunk under cursor".to_string()),
            ),
            (
                "GitHunkReset",
                0,
                Err("warning:No Git hunk under cursor".to_string()),
            ),
        ] {
            runtime.execute_command(command).await.unwrap();
            let deadline = Instant::now() + GIT_WAIT;
            let result = loop {
                pump_process_events(&mut runtime).await.unwrap();
                let mut result = None;
                while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                    match request {
                        PluginRequest::GetWindows { request_id } => {
                            let buffer_path = if cursor_line < 0 {
                                String::new()
                            } else {
                                file.display().to_string()
                            };
                            runtime
                                .resolve_request(
                                    request_id,
                                    serde_json::json!({
                                        "windows": [{
                                            "buffer_path": buffer_path,
                                            "buffer_index": 7,
                                            "active": true
                                        }]
                                    }),
                                )
                                .await
                                .unwrap();
                        }
                        PluginRequest::GetSelection { request_id } => {
                            runtime
                                .resolve_request(request_id, serde_json::Value::Null)
                                .await
                                .unwrap();
                        }
                        PluginRequest::GetBufferText { request_id, .. } => {
                            runtime
                                .resolve_request(
                                    request_id,
                                    serde_json::json!({ "text": modified.clone() }),
                                )
                                .await
                                .unwrap();
                        }
                        PluginRequest::GetCursorPosition { request_id } => {
                            runtime
                                .resolve_request(
                                    request_id,
                                    serde_json::json!({ "x": 0, "y": cursor_line }),
                                )
                                .await
                                .unwrap();
                        }
                        PluginRequest::SetCursorPosition { x, y, jump } => {
                            assert!(jump);
                            result = Some(Ok((x, y)));
                        }
                        PluginRequest::Action(Action::PrintWarning(message)) => {
                            result = Some(Err(format!("warning:{message}")));
                        }
                        PluginRequest::Action(Action::Print(message)) => {
                            result = Some(Err(message));
                        }
                        _ => {}
                    }
                }
                if let Some(result) = result {
                    break result;
                }
                assert!(Instant::now() < deadline, "hunk action did not complete");
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert_eq!(result, expected);
        }
    }

    async fn notify_due_timers(runtime: &mut Runtime) {
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify("timeout:callback", json!({ "timer_id": timer_id }))
                    .await
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn project_search_native_query_supersedes_an_owned_request() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_project_search(&mut runtime).await;
        let handle = open_project_search_picker(&mut runtime).await;
        runtime
            .notify_picker(handle, PickerCallback::Query("first".into()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        notify_due_timers(&mut runtime).await;
        let id = drain_collect()
            .into_iter()
            .find_map(|request| match request {
                PluginRequest::SearchWorkspaceContent {
                    options,
                    request_id,
                } if options.query.pattern == "first" => Some(request_id),
                _ => None,
            })
            .expect("FFF search must work with no process permissions");
        runtime
            .notify_picker(handle, PickerCallback::Query("second".into()))
            .unwrap();
        assert!(drain_collect().into_iter().any(|r| matches!(r,
            PluginRequest::CancelWorkspaceSearch { request_id } if request_id == id)));
        assert!(!runtime
            .resolve_request(id, serde_json::json!({}))
            .await
            .unwrap());
        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();
        drain_requests();
    }

    #[tokio::test]
    async fn project_search_badges_follow_scope_toggles_before_any_query() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_project_search(&mut runtime).await;
        let handle = open_project_search_picker(&mut runtime).await;
        let mut toggle = |action: &str| {
            runtime
                .notify_picker(
                    handle,
                    PickerCallback::Action {
                        action: action.to_string(),
                        item: None,
                        query: String::new(),
                    },
                )
                .unwrap();
            drain_collect()
                .into_iter()
                .filter_map(|request| match request {
                    PluginRequest::UpdatePickerBadges { id, badges } if id == handle.get() => {
                        Some(badges)
                    }
                    _ => None,
                })
                .last()
                .unwrap_or_else(|| panic!("{action} must refresh the picker badges"))
        };

        assert_eq!(toggle("toggle_hidden"), ["+hidden"]);
        assert_eq!(toggle("toggle_ignored"), ["+hidden", "+ignored"]);
        assert_eq!(toggle("toggle_all"), Vec::<String>::new());
        assert_eq!(toggle("toggle_all"), ["+hidden", "+ignored"]);
        assert_eq!(toggle("toggle_regex"), ["literal", "+hidden", "+ignored"]);
        assert_eq!(
            toggle("toggle_follow"),
            ["literal", "+hidden", "+ignored", "+symlinks"]
        );
        assert!(toggle("reset_filters").is_empty());

        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();
        drain_requests();
    }

    #[tokio::test]
    async fn project_search_restores_filters_and_resets_the_current_query() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_project_search(&mut runtime).await;
        let handle = open_project_search_picker_with_filters(
            &mut runtime,
            serde_json::json!({ "hidden": true, "ignored": true, "follow": true, "regex": false }),
            &["literal", "+hidden", "+ignored", "+symlinks"],
        )
        .await;
        runtime
            .notify_picker(handle, PickerCallback::Query("needle".to_string()))
            .unwrap();
        drain_requests();
        runtime
            .notify_picker(
                handle,
                PickerCallback::Action {
                    action: "reset_filters".to_string(),
                    item: None,
                    query: "needle".to_string(),
                },
            )
            .unwrap();
        let requests = drain_collect();
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SetPluginStorage { plugin, key, value }
                if plugin == "project_search"
                    && key == "filters"
                    && value == &serde_json::json!({
                        "hidden": false, "ignored": false, "follow": false, "regex": true
                    })
        )));
        assert!(requests.iter().any(|request| matches!(
            request,
            PluginRequest::SearchWorkspaceContent { options, .. }
                if options.query.pattern == "needle"
                    && options.query.regex
                    && options.query.visibility == red_workspace_search::Visibility::default()
        )));
    }

    #[tokio::test]
    async fn project_search_displays_workspace_results_without_process_permissions() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_project_search(&mut runtime).await;
        let handle = open_project_search_picker(&mut runtime).await;
        let query = "needle".to_string();
        runtime
            .notify_picker(handle, PickerCallback::Query(query.clone()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        notify_due_timers(&mut runtime).await;
        let request_id = drain_collect()
            .into_iter()
            .find_map(|request| match request {
                PluginRequest::SearchWorkspaceContent {
                    options,
                    request_id,
                } if options.query.pattern == query => Some(request_id),
                _ => None,
            })
            .expect("Find in Files should issue a workspace search");

        let path = std::env::current_dir().unwrap().join("notes.txt");
        let preview = json!({"path": path, "line": 2, "column": 5, "matches": [[5,11]]});
        let row = json!({
            "id":"test-row", "label":"notes.txt", "kind":"FileMatch", "annotation":":3:6",
            "detail":"😀 needle", "detail_matches":[[2,8]], "preview":preview,
            "data":{"preview":preview, "location":{"path":path, "line":2, "column":5, "column_encoding":"utf8-byte"}}
        });
        assert!(runtime
            .notify_plugin_isolated(
                "project_search",
                "workspace_search:first_match",
                json!({"request_id":request_id.get(), "item":row})
            )
            .is_empty());
        assert!(drain_collect().iter().any(|request| matches!(request,
            PluginRequest::UpdatePickerItems { id, items } if *id == handle.get() && items.len() == 1 && items[0].id == "test-row")));

        runtime
            .resolve_request(
                request_id,
                json!({
                    "preview_enabled":true, "items":[row], "total":1, "truncated":false, "error":""
                }),
            )
            .await
            .unwrap();
        let item = drain_collect()
            .into_iter()
            .find_map(|request| match request {
                PluginRequest::UpdatePickerItems { id, items } if id == handle.get() => {
                    items.into_iter().next()
                }
                _ => None,
            })
            .expect("completed search must populate the picker");
        assert_eq!(item.label, "notes.txt");
        assert!(item.preview.is_some());

        runtime
            .notify_picker(
                handle,
                PickerCallback::Action {
                    action: "toggle_preview".to_string(),
                    item: Some(item.clone()),
                    query: query.clone(),
                },
            )
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } => {
                assert_eq!(id, handle.get());
                assert!(items.iter().all(|item| item.preview.is_none()));
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerStatus { id, .. } => assert_eq!(id, handle.get()),
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerBadges { id, badges } => {
                assert_eq!(id, handle.get());
                assert!(
                    badges.is_empty(),
                    "preview is not a scope badge: {badges:?}"
                );
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .notify_picker(handle, PickerCallback::Selected(item))
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetPluginStorage {
                plugin, key, value, ..
            } => {
                assert_eq!(plugin, "project_search");
                assert_eq!(key, "history_by_cwd");
                assert_eq!(value, serde_json::json!({ ".": [query] }));
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ClosePicker { id } => assert_eq!(id, handle.get()),
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenLocation { location, target } => {
                assert_eq!(PathBuf::from(location.path), path);
                assert_eq!(target, crate::plugin::OpenLocationTarget::Current);
            }
            _ => panic!("unexpected plugin request"),
        }
        assert!(runtime.picker_plugin(handle).is_none());
        assert!(!runtime
            .notify_picker(handle, PickerCallback::Query("stale".to_string()))
            .unwrap());
    }

    #[tokio::test]
    async fn session_restore_loads_matching_snapshot_and_saves_only_clean_buffers() {
        drain_requests();

        let snapshot = serde_json::json!({
            "version": 2,
            "cwd": "/tmp/project",
            "saved_at": 1,
            "buffers": [
                {
                    "index": 0,
                    "path": "src/main.rs",
                    "dirty": false,
                    "cursor": { "x": 0, "y": 0 },
                    "viewport_top": 0,
                },
                {
                    "index": 1,
                    "path": "scratch.rs",
                    "dirty": true,
                    "cursor": { "x": 0, "y": 0 },
                    "viewport_top": 0,
                }
            ],
            "current_buffer_index": 0,
            "window_layout": {
                "active_window_id": 0,
                "root": {
                    "kind": "window",
                    "buffer_index": 0,
                    "vtop": 0,
                    "vleft": 0,
                    "cx": 0,
                    "cy": 0,
                    "vx": 0,
                }
            },
            "panels": {
                "panels": [{
                    "id": "agent-conversation",
                    "kind": "text",
                    "visible": true,
                    "z_index": 0,
                    "side": "right"
                }],
                "focused": "agent-conversation"
            }
        });
        let mut runtime = Runtime::new();
        runtime
            .load_bundled_plugin("session_restore")
            .await
            .unwrap();

        runtime
            .notify("editor:ready", serde_json::json!({}))
            .await
            .unwrap();
        let resumed_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("startup_session_resumed"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(resumed_request_id, serde_json::json!({ "value": false }))
            .await
            .unwrap();
        let startup_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("startup_file_count"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(startup_request_id, serde_json::json!({ "value": 0 }))
            .await
            .unwrap();
        let storage_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "session_restore");
                assert_eq!(key, "latest");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(
                storage_request_id,
                serde_json::json!({ "value": snapshot.clone() }),
            )
            .await
            .unwrap();
        let cwd_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("cwd"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(
                cwd_request_id,
                serde_json::json!({ "value": "/tmp/project" }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::RestoreEditorState {
                request_id,
                snapshot,
            } => {
                assert!(request_id.get() > 0);
                assert_eq!(snapshot.buffers.len(), 2);
                assert_eq!(snapshot.panels.panels.len(), 1);
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime.before_exit(snapshot).await.unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SetPluginStorage {
                plugin, key, value, ..
            } => {
                assert_eq!(plugin, "session_restore");
                assert_eq!(key, "latest");
                assert_eq!(value["buffers"].as_array().unwrap().len(), 1);
                assert_eq!(value["buffers"][0]["path"], "src/main.rs");
                assert_eq!(value["panels"]["panels"][0]["id"], "agent-conversation");
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn session_restore_does_not_override_core_recovery() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime
            .load_bundled_plugin("session_restore")
            .await
            .unwrap();

        runtime
            .notify("editor:ready", serde_json::json!({}))
            .await
            .unwrap();
        let resumed_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("startup_session_resumed"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .resolve_request(resumed_request_id, serde_json::json!({ "value": true }))
            .await
            .unwrap();

        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn neotree_coalesces_refreshes_and_preserves_stale_status_on_error() {
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        let state = |runtime: &Runtime| runtime.lua_state("neotree");
        let request = RequestId::from_raw(state(&runtime)["git_request"].as_i64().unwrap());
        drain_requests();
        for _ in 0..5 {
            runtime
                .notify("panel:event:neotree", json!({"action":"refresh"}))
                .await
                .unwrap();
        }
        while let Some(request) = runtime.try_recv_request() {
            assert!(!matches!(request, PluginRequest::GetGitStatus { .. }));
        }
        let timer = state(&runtime)["git_timer"].clone();
        runtime
            .notify("timeout:callback", json!({"timer_id":timer}))
            .await
            .unwrap();
        assert!(
            matches!(runtime.try_recv_request(), Some(PluginRequest::SetPanelStatus { status, .. }) if status.contains("1s"))
        );
        runtime.resolve_request(request, json!({
            "root":"/repo", "statuses":[], "status_index":{"/repo/a.rs":"modified"}, "error":null
        })).await.unwrap();
        let previous = state(&runtime)["status_entries"].clone();
        assert!(!previous.as_array().unwrap().is_empty());
        let refresh_timer = state(&runtime)["git_refresh_timer"].clone();
        assert_ne!(refresh_timer, "");
        drain_requests();
        runtime
            .notify("timeout:callback", json!({"timer_id":refresh_timer}))
            .await
            .unwrap();
        let next = match runtime.try_recv_request().unwrap() {
            PluginRequest::GetGitStatus { request_id, .. } => request_id,
            _ => panic!("expected one follow-up scan"),
        };
        assert!(runtime.try_recv_request().is_none());
        runtime
            .resolve_request(
                next,
                json!({"root":null,"statuses":[],"status_index":{},"error":"timed out"}),
            )
            .await
            .unwrap();
        assert_eq!(state(&runtime)["status_entries"], previous);
        assert!(
            matches!(runtime.try_recv_request(), Some(PluginRequest::SetPanelStatus { status, .. }) if status == "Git stale · R retry")
        );
        assert_eq!(state(&runtime)["git_refresh_timer"], "");
        runtime
            .notify("panel:event:neotree", json!({"action":"refresh"}))
            .await
            .unwrap();
        assert_ne!(state(&runtime)["git_request"], 0);
    }

    #[tokio::test]
    async fn neotree_discards_late_results_after_close_and_reopen() {
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        let mut git_request = None;
        let mut directory_request = None;
        while let Some(request) = runtime.try_recv_request() {
            match request {
                PluginRequest::GetGitStatus { request_id, .. } => git_request = Some(request_id),
                PluginRequest::ListDirectory { request_id, .. } => {
                    directory_request = Some(request_id)
                }
                _ => {}
            }
        }
        runtime.execute_command("NeoTree").await.unwrap();
        assert!(std::iter::from_fn(|| runtime.try_recv_request())
            .any(|request| matches!(request, PluginRequest::CancelGitStatus { .. })));
        runtime.execute_command("NeoTree").await.unwrap();
        drain_requests();
        assert!(!runtime
            .resolve_request(git_request.unwrap(), json!({}))
            .await
            .unwrap());
        runtime.resolve_request(directory_request.unwrap(), json!({
            "path":".", "entries":[{"name":"old.rs","path":"./old.rs","kind":"file"}], "error":null
        })).await.unwrap();
        assert!(
            runtime.try_recv_request().is_none(),
            "late listing must not render or install a watch"
        );
    }

    #[tokio::test]
    async fn neotree_file_workspace_reveals_nested_files_and_restores_session_tree() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        let listing = |runtime: &Runtime, expected: &str| {
            std::iter::from_fn(|| runtime.try_recv_request())
                .find_map(|r| match r {
                    PluginRequest::ListDirectory { path, request_id } if path == expected => {
                        Some(request_id)
                    }
                    _ => None,
                })
                .unwrap()
        };
        let old = listing(&runtime, ".");
        runtime
            .execute_command("NeoTreeFileWorkspace")
            .await
            .unwrap();
        let context = std::iter::from_fn(|| runtime.try_recv_request())
            .find_map(|r| match r {
                PluginRequest::GetConfig { key, request_id }
                    if key.as_deref() == Some("file_workspace") =>
                {
                    Some(request_id)
                }
                _ => None,
            })
            .unwrap();
        runtime
            .resolve_request(
                context,
                json!({"value":{
                    "cwd":"/session", "root":"/other", "file":"/other/src/main.rs"
                }}),
            )
            .await
            .unwrap();
        let root = listing(&runtime, "/other");
        runtime
            .resolve_request(old, json!({"path":".","entries":[]}))
            .await
            .unwrap();
        runtime
            .resolve_request(
                root,
                json!({"path":"/other","entries":[
                    {"name":"src","kind":"directory"}
                ]}),
            )
            .await
            .unwrap();
        let src = listing(&runtime, "/other/src");
        runtime
            .resolve_request(
                src,
                json!({"path":"/other/src","entries":[
                    {"name":"main.rs","kind":"file"}
                ]}),
            )
            .await
            .unwrap();
        assert!(std::iter::from_fn(|| runtime.try_recv_request()).any(|r|
            matches!(r, PluginRequest::SelectPanelRow { row_id, .. } if row_id == "./src/main.rs")));
        let row = json!({"path":"./src/main.rs","kind":"file","id":"./src/main.rs"});
        runtime
            .notify("panel:event:neotree", json!({"action":"r","row":row}))
            .await
            .unwrap();
        assert!(std::iter::from_fn(|| runtime.try_recv_request())
            .all(|r| !matches!(r, PluginRequest::OpenCallbackInput { .. })));
        runtime
            .notify(
                "panel:event:neotree",
                json!({"action":"activate","row":row}),
            )
            .await
            .unwrap();
        assert!(std::iter::from_fn(|| runtime.try_recv_request()).any(|r|
            matches!(r, PluginRequest::OpenLocation { location, .. } if location.path == "/other/src/main.rs")));
        runtime.execute_command("NeoTree").await.unwrap();
        listing(&runtime, ".");
    }

    #[tokio::test]
    async fn felix_native_neotree_lists_watches_and_opens_relative_to_the_document_directory() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime
            .execute_command("NeoTreeDocumentDirectory")
            .await
            .unwrap();
        let requests = |runtime: &Runtime| {
            std::iter::from_fn(|| runtime.try_recv_request()).collect::<Vec<_>>()
        };
        let windows = requests(&runtime)
            .into_iter()
            .find_map(|r| match r {
                PluginRequest::GetWindows { request_id } => Some(request_id),
                _ => None,
            })
            .unwrap();
        runtime
            .resolve_request(
                windows,
                json!({"windows":[{"active":true,"buffer_path":"src/main.rs"}]}),
            )
            .await
            .unwrap();
        let cwd = requests(&runtime)
            .into_iter()
            .find_map(|r| match r {
                PluginRequest::GetConfig { request_id, .. } => Some(request_id),
                _ => None,
            })
            .unwrap();
        runtime
            .resolve_request(cwd, json!({"value":"/repo"}))
            .await
            .unwrap();
        let initial = requests(&runtime);
        assert!(initial
            .iter()
            .any(|r| matches!(r, PluginRequest::GetGitStatus{path,..} if path == "/repo/src")));
        let listing = initial
            .into_iter()
            .find_map(|r| match r {
                PluginRequest::ListDirectory { path, request_id } if path == "/repo/src" => {
                    Some(request_id)
                }
                _ => None,
            })
            .unwrap();
        runtime
            .resolve_request(
                listing,
                json!({"path":"/repo/src","entries":[
            {"name":"sibling.rs","path":"/repo/src/sibling.rs","kind":"file"}], "error":null}),
            )
            .await
            .unwrap();
        let rendered = requests(&runtime);
        assert!(rendered
            .iter()
            .any(|r| matches!(r, PluginRequest::WatchDirectory{path,..} if path == "/repo/src")));
        let row = rendered
            .into_iter()
            .find_map(|r| match r {
                PluginRequest::UpdatePanel { rows, .. } => {
                    rows.into_iter().find(|row| row.id == "./sibling.rs")
                }
                _ => None,
            })
            .unwrap();
        runtime
            .notify("panel:event:neotree", json!({"action":"i","row":row}))
            .await
            .unwrap();
        assert!(requests(&runtime).into_iter().any(|r| matches!(r, PluginRequest::FileOperation{operation,..} if operation["path"] == "./src/sibling.rs")));
        runtime
            .notify(
                "panel:event:neotree",
                json!({"action":"activate","row":row}),
            )
            .await
            .unwrap();
        assert!(requests(&runtime).into_iter().any(|r| matches!(r, PluginRequest::OpenLocation{location,..} if location.path == "/repo/src/sibling.rs")));
        runtime.execute_command("NeoTree").await.unwrap();
        assert!(requests(&runtime)
            .into_iter()
            .any(|r| matches!(r, PluginRequest::ListDirectory { path,.. } if path == ".")));
    }

    #[tokio::test]
    async fn neotree_renders_a_panel_expands_directories_and_opens_files() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();

        runtime.execute_command("NeoTree").await.unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::CreatePanel { id, config } => {
                assert_eq!(id, "neotree");
                assert_eq!(config.side, crate::plugin::PanelSide::Left);
                assert_eq!(config.width, 30);
                assert_eq!(
                    config.surface.as_ref().unwrap().background,
                    ["sideBar.background", "editor.background"]
                );
                assert_eq!(
                    config.border.as_ref().unwrap().foreground,
                    [
                        "sideBar.border",
                        "panel.border",
                        "editorLineNumber.foreground"
                    ]
                );
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].id, "loading");
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::FocusPanel { id } => assert_eq!(id, "neotree"),
            _ => panic!("unexpected plugin request"),
        }
        let _cwd_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetConfig { request_id, key } => {
                assert_eq!(key.as_deref(), Some("cwd"));
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        let _windows_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetWindows { request_id } => request_id,
            _ => panic!("unexpected plugin request"),
        };
        let root_directory_request_id = loop {
            if let PluginRequest::ListDirectory { path, request_id } =
                ACTION_DISPATCHER.recv_request()
            {
                assert_eq!(path, ".");
                break request_id;
            }
        };
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetGitStatus { path, request_id } => {
                assert_eq!(path, ".");
                assert!(request_id.get() > 0);
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .resolve_request(
                root_directory_request_id,
                serde_json::json!({
                    "path": ".",
                    "entries": [
                        { "name": "src", "path": "./src", "kind": "directory" },
                        { "name": "Cargo.toml", "path": "./Cargo.toml", "kind": "file" }
                    ],
                    "error": null
                }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WatchDirectory {
                path,
                watch_id,
                recursive,
                ..
            } => {
                assert_eq!(path, ".");
                assert_eq!(watch_id, 700);
                assert!(!recursive);
            }
            _ => panic!("unexpected plugin request"),
        }
        let root_rows = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows.len(), 3);
                assert_eq!(rows[0].id, ".");
                assert_eq!(rows[1].id, "./src");
                assert_eq!(rows[2].id, "./Cargo.toml");
                rows
            }
            _ => panic!("unexpected plugin request"),
        };

        let directory_row = serde_json::to_value(&root_rows[1]).unwrap();
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({
                    "action": "activate",
                    "row": directory_row,
                }),
            )
            .await
            .unwrap();
        let src_directory_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ListDirectory { path, request_id } => {
                assert_eq!(path, "./src");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows.len(), 4);
                assert_eq!(rows[2].id, "notice:./src");
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .resolve_request(
                src_directory_request_id,
                serde_json::json!({
                    "path": "./src",
                    "entries": [
                        { "name": "main.rs", "path": "./src/main.rs", "kind": "file" }
                    ],
                    "error": null
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WatchDirectory {
                path,
                watch_id,
                recursive,
                ..
            } => {
                assert_eq!(path, "./src");
                assert_eq!(watch_id, 701);
                assert!(!recursive);
            }
            _ => panic!("unexpected plugin request"),
        }
        let expanded_rows = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows.len(), 4);
                assert_eq!(rows[2].id, "./src/main.rs");
                rows
            }
            _ => panic!("unexpected plugin request"),
        };

        let file_row = serde_json::to_value(&expanded_rows[2]).unwrap();
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({
                    "action": "activate",
                    "row": file_row,
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenLocation { location, target } => {
                assert_eq!(location.path, "./src/main.rs");
                assert_eq!(target, crate::plugin::OpenLocationTarget::Current);
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UnwatchDirectory { watch_id } => assert_eq!(watch_id, 700),
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UnwatchDirectory { watch_id } => assert_eq!(watch_id, 701),
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ClosePanel { id } => assert_eq!(id, "neotree"),
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::FocusEditor => {}
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn neotree_search_opens_inline_and_renders_collapsed_descendant_matches() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        drain_requests();

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({ "action": "D", "row": { "path": ".", "kind": "directory" } }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenPanelSearch {
                id,
                initial,
                prefix,
            } => {
                assert_eq!(id, "neotree");
                assert_eq!(initial, "");
                assert_eq!(prefix, "D");
            }
            _ => panic!("expected inline Neo-tree search"),
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanelSearch { status, .. } if status.contains("Esc")
        ));

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({ "action": "search_query", "text": "ui pick", "row": null }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanelSearch { status, .. } if status == "…"
        ));
        std::thread::sleep(Duration::from_millis(75));
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify(
                        "timeout:callback",
                        serde_json::json!({ "timer_id": timer_id }),
                    )
                    .await
                    .unwrap();
            }
        }
        let PluginRequest::SearchWorkspacePaths {
            directories_only: true,
            request_id: directory_request,
            ..
        } = ACTION_DISPATCHER.recv_request()
        else {
            panic!("expected a directory search");
        };
        runtime
            .notify("panel:event:neotree", json!({ "action": "/" }))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::OpenPanelSearch { prefix, initial, .. }
                if prefix == "/" && initial == "ui pick"
        ));
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SearchWorkspacePaths {
                path,
                query,
                directories_only,
                request_id,
            } => {
                assert_eq!(path, ".");
                assert_eq!(query, "ui pick");
                assert!(!directories_only);
                request_id
            }
            _ => panic!("expected native workspace search request"),
        };

        // A refresh starts a new search with the same text and mode.
        let superseded = request_id;
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({"action":"refresh","row":null}),
            )
            .await
            .unwrap();
        let requests =
            std::iter::from_fn(|| ACTION_DISPATCHER.try_recv_request()).collect::<Vec<_>>();
        let request_id = requests
            .iter()
            .find_map(|req| match req {
                PluginRequest::SearchWorkspacePaths { request_id, .. } => Some(*request_id),
                _ => None,
            })
            .expect("refresh should restart search");
        runtime
            .resolve_request(
                superseded,
                serde_json::json!({
                    "query":"ui pick","directories_only":false,"children":[],"expanded":[],
                    "matches":[],"total":0,"truncated":false,"error":null
                }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .resolve_request(request_id, serde_json::json!({
                "query": "ui pick",
                "directories_only": false,
                "children": [
                    { "path": ".", "entries": [{ "name": "src", "path": "./src", "kind": "directory" }], "truncated": false },
                    { "path": "./src", "entries": [{ "name": "ui", "path": "./src/ui", "kind": "directory" }], "truncated": false },
                    { "path": "./src/ui", "entries": [{ "name": "file_picker.rs", "path": "./src/ui/file_picker.rs", "kind": "file" }], "truncated": false }
                ],
                "expanded": [".", "./src", "./src/ui"],
                "matches": [{ "path": "./src/ui/file_picker.rs", "ranges": [[5, 9]] }],
                "total": 1,
                "truncated": false,
                "error": null
            }))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanelSearch { status, .. } if status == "1"
        ));
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { rows, .. } => {
                assert_eq!(rows.len(), 4);
                assert_eq!(rows[3].id, "./src/ui/file_picker.rs");
                assert!(rows[3]
                    .segments
                    .iter()
                    .any(|segment| segment.text == "pick"));
            }
            _ => panic!("expected filtered Neo-tree projection"),
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::SelectPanelRow { row_id, .. }
                if row_id == "./src/ui/file_picker.rs"
        ));

        let root = tempfile::tempdir().unwrap();
        let stale = crate::workspace_paths::TreePathCache::default()
            .for_root(root.path())
            .search("ui pick", true);
        runtime
            .resolve_request(directory_request, json!(stale))
            .await
            .unwrap();
        assert!(
            ACTION_DISPATCHER.try_recv_request().is_none(),
            "late directory results must leave the selected file and match count intact"
        );
    }

    #[tokio::test]
    async fn neotree_search_virtualizes_deep_results_natively() {
        drain_requests();
        let root = tempfile::tempdir().unwrap();
        for index in 0..80 {
            let directory = root.path().join(format!(
                "group-{index:03}/src/components/features/editor/sidebar/tests"
            ));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(format!("needle-{index:03}.rs")), "").unwrap();
        }
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        drain_requests();
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({"action":"/", "row":{"id":"."}}),
            )
            .await
            .unwrap();
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({"action":"search_query", "text":"needle", "row":null}),
            )
            .await
            .unwrap();
        drain_requests();
        std::thread::sleep(Duration::from_millis(75));
        for callback in runtime.poll_timer_callbacks() {
            if let PluginRequest::TimeoutCallback { timer_id } = callback {
                runtime
                    .notify("timeout:callback", serde_json::json!({"timer_id":timer_id}))
                    .await
                    .unwrap();
            }
        }
        let PluginRequest::SearchWorkspacePaths { request_id, .. } =
            ACTION_DISPATCHER.recv_request()
        else {
            panic!("expected workspace search");
        };
        let result = crate::workspace_paths::TreePathCache::default()
            .for_root(root.path())
            .search("needle", false);
        runtime
            .resolve_request(request_id, serde_json::to_value(result).unwrap())
            .await
            .unwrap();
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::UpdatePanelSearch { status, .. } if status == "80+")
        );
        let PluginRequest::UpdateTreePanel { model, .. } = ACTION_DISPATCHER.recv_request() else {
            panic!("deep search must use the native virtual tree");
        };
        assert_eq!(model.len(), 1 + 48 * 8);
        let first_file = model.row(8).unwrap();
        assert!(first_file.id.ends_with("needle-000.rs"));
        assert!(first_file
            .segments
            .iter()
            .any(|segment| segment.text == "needle"
                && segment
                    .semantic
                    .as_ref()
                    .is_some_and(|style| style.bold == Some(true))));
        assert!(model
            .row(model.len() - 1)
            .unwrap()
            .id
            .ends_with("needle-047.rs"));
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::SelectPanelRow { row_id, .. } if row_id == first_file.id)
        );
        runtime
            .notify("panel:event:neotree", json!({"action":"search_keep"}))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::KeepPanelSearch { .. }
        ));
        runtime
            .notify("panel:event:neotree", json!({"action":"Ctrl-x"}))
            .await
            .unwrap();
        let events = drain_collect();
        assert!(matches!(
            events.first(),
            Some(PluginRequest::ClosePanelSearch { .. })
        ));
        assert!(
            matches!(events.last(), Some(PluginRequest::SelectPanelRow { row_id, .. }) if row_id == ".")
        );
    }

    #[tokio::test]
    async fn neotree_search_reveals_real_siblings_and_restores_the_original_row() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        let listing = |expected: &str| {
            drain_collect()
                .into_iter()
                .find_map(|r| match r {
                    PluginRequest::ListDirectory { path, request_id } if path == expected => {
                        Some(request_id)
                    }
                    _ => None,
                })
                .expect("expected an ordinary directory listing")
        };
        let src = json!({"name":"src","path":"./src","kind":"directory"});
        let readme = json!({"name":"README","path":"./README","kind":"file","id":"./README"});
        runtime
            .resolve_request(listing("."), json!({"path":".","entries":[src,readme]}))
            .await
            .unwrap();
        drain_requests();
        let folder = json!({"name":"widgets","path":"./src/widgets","kind":"directory","id":"./src/widgets"});
        let file = json!({"name":"widget.rs","path":"./src/widget.rs","kind":"file","id":"./src/widget.rs"});
        let topic = "panel:event:neotree";
        for (action, target) in [
            ("search_submit", &folder),
            ("search_reveal", &file),
            ("search_submit", &file),
        ] {
            runtime
                .notify(topic, json!({"action":"/","row":readme}))
                .await
                .unwrap();
            runtime
                .notify(topic, json!({"action":"search_query","text":"widget"}))
                .await
                .unwrap();
            drain_requests();
            runtime
                .notify(topic, json!({"action":action,"row":readme}))
                .await
                .unwrap();
            assert!(drain_collect().is_empty(), "ignore Enter during debounce");
            tokio::time::sleep(Duration::from_millis(75)).await;
            notify_due_timers(&mut runtime).await;
            let PluginRequest::SearchWorkspacePaths { request_id, .. } =
                ACTION_DISPATCHER.recv_request()
            else {
                panic!("expected path search");
            };
            runtime.resolve_request(request_id, json!({
                "query":"widget","directories_only":false,"total":2,"truncated":false,
                "children":[{"path":".","entries":[src]},{"path":"./src","entries":[folder,file]}],
                "expanded":[".","./src"],"matches":[{"path":folder["path"],"ranges":[]},{"path":file["path"],"ranges":[]}]
            })).await.unwrap();
            drain_requests();
            runtime
                .notify(topic, json!({"action":action,"row":target}))
                .await
                .unwrap();
            if action == "search_submit" && target["kind"] == "file" {
                let events = drain_collect();
                assert!(events.iter().any(|r| matches!(r, PluginRequest::OpenLocation {location,..} if location.path == "./src/widget.rs")));
                assert!(events
                    .iter()
                    .any(|r| matches!(r, PluginRequest::ClosePanel { .. })));
                break;
            }
            assert!(matches!(
                ACTION_DISPATCHER.recv_request(),
                PluginRequest::ClosePanelSearch { .. }
            ));
            if target["kind"] == "directory" {
                runtime
                    .resolve_request(
                        listing("./src"),
                        json!({"path":"./src","entries":[folder,file,
                            {"name":"other.rs","path":"./src/other.rs","kind":"file"}
                        ]}),
                    )
                    .await
                    .unwrap();
            }
            let events = drain_collect();
            assert!(events.iter().any(|r| matches!(r, PluginRequest::UpdatePanel { rows, .. }
                if rows.iter().any(|row| row.id == "./README") && rows.iter().any(|row| row.id == "./src/other.rs"))));
            assert!(
                matches!(events.last(), Some(PluginRequest::SelectPanelRow { row_id, .. }) if row_id == target["path"].as_str().unwrap())
            );

            runtime
                .notify(topic, json!({"action":"/","row":target}))
                .await
                .unwrap();
            runtime
                .notify(topic, json!({"action":"search_query","text":"other"}))
                .await
                .unwrap();
            drain_requests();
            runtime
                .notify(topic, json!({"action":"search_cancel","row":readme}))
                .await
                .unwrap();
            let events = drain_collect();
            assert!(
                matches!(events.last(), Some(PluginRequest::SelectPanelRow { row_id, .. }) if row_id == target["id"].as_str().unwrap())
            );
        }
    }

    #[tokio::test]
    async fn neotree_directory_search_and_persistent_filter_have_distinct_modes() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        drain_requests();

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({ "action": "D", "row": null }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::OpenPanelSearch { prefix, .. } if prefix == "D"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanelSearch { status, .. } if status.contains("Esc")
        ));
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({ "action": "search_cancel", "row": null }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::ClosePanelSearch { .. }
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanel { .. }
        ));

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({ "action": "f", "row": null }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::OpenPanelSearch { prefix, .. } if prefix == "f"
        ));
        runtime
            .notify(
                "panel:event:neotree",
                json!({"action":"search_query","text":"src"}),
            )
            .await
            .unwrap();
        drain_requests();
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({
                    "action": "search_submit",
                    "row": { "path": "./src", "kind": "directory" },
                    "text": "src"
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::KeepPanelSearch { .. }
        ));
    }

    #[tokio::test]
    async fn neotree_restores_expanded_directories_without_stealing_focus() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();

        runtime
            .notify(
                "editor:panes_restore",
                serde_json::json!({
                    "panels": [{ "id": "neotree", "visible": true }]
                }),
            )
            .await
            .unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetPluginStorage {
                plugin,
                key,
                request_id,
            } => {
                assert_eq!(plugin, "neotree");
                assert_eq!(key, "pane_session");
                request_id
            }
            _ => panic!("expected Neo-tree storage request"),
        };
        runtime
            .resolve_request(
                request_id,
                serde_json::json!({
                    "value": { "expanded": [".", "./bios", "./rom", "./gone"], "selected": [] }
                }),
            )
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::CreatePanel { id, .. } if id == "neotree"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanel { id, .. } if id == "neotree"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::GetConfig { .. }
        ));

        let root = drain_collect()
            .into_iter()
            .find_map(|request| match request {
                PluginRequest::ListDirectory { path, request_id } if path == "." => {
                    Some(request_id)
                }
                _ => None,
            })
            .unwrap();
        runtime
            .resolve_request(
                root,
                json!({
                    "path": ".",
                    "entries": [
                        {"name":"bios","path":"./bios","kind":"directory"},
                        {"name":"rom","path":"./rom","kind":"directory"},
                        {"name":"src","path":"./src","kind":"directory"}
                    ]
                }),
            )
            .await
            .unwrap();

        let mut listings = drain_collect()
            .into_iter()
            .filter_map(|request| match request {
                PluginRequest::ListDirectory { path, request_id } => Some((path, request_id)),
                _ => None,
            })
            .collect::<Vec<_>>();
        listings.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            listings
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            ["./bios", "./rom"]
        );
        for (path, request_id) in listings.into_iter().rev() {
            runtime
                .resolve_request(request_id, json!({
                    "path": path,
                    "entries": [{"name":"test.rom","path":format!("{path}/test.rom"),"kind":"file"}]
                }))
                .await
                .unwrap();
        }
        let rows = drain_collect()
            .into_iter()
            .rev()
            .find_map(|request| match request {
                PluginRequest::UpdatePanel { rows, .. } => Some(rows),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            [
                ".",
                "./bios",
                "./bios/test.rom",
                "./rom",
                "./rom/test.rom",
                "./src"
            ]
        );
    }

    #[tokio::test]
    async fn neotree_help_opens_a_picker_and_keeps_the_plugin_running() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();

        for _ in 0..2 {
            runtime
                .notify(
                    "panel:event:neotree",
                    serde_json::json!({ "action": "?", "row": null }),
                )
                .await
                .unwrap();
            let (handle, item) = match ACTION_DISPATCHER.recv_request() {
                PluginRequest::OpenCallbackPicker {
                    owner,
                    handle,
                    title,
                    items,
                    ..
                } => {
                    assert_eq!(owner, "neotree");
                    assert_eq!(title.as_deref(), Some("Neo-tree keys"));
                    (handle, items.into_iter().next().unwrap())
                }
                _ => panic!("expected the Neo-tree help picker"),
            };
            runtime
                .notify_picker(handle, PickerCallback::Selected(item))
                .unwrap();
            assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        }
    }

    #[tokio::test]
    async fn neotree_emits_create_and_multi_item_delete_file_operations() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({
                    "action": "a",
                    "row": { "path": "./src", "kind": "directory" },
                }),
            )
            .await
            .unwrap();
        let create_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackInput {
                owner,
                handle,
                title,
                initial,
            } => {
                assert_eq!(owner, "neotree");
                assert_eq!(title, "New file or directory (trailing /)");
                assert_eq!(initial, "");
                handle
            }
            _ => panic!("expected Neo-tree create prompt"),
        };
        runtime
            .notify_composer(
                create_handle,
                ComposerCallback::Submitted("generated/".to_string()),
            )
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::FileOperation {
                operation,
                request_id,
            } => {
                assert_eq!(
                    operation,
                    serde_json::json!({
                        "kind": "create_directory",
                        "path": "./src/generated",
                    })
                );
                assert!(request_id.get() > 0);
            }
            _ => panic!("expected Neo-tree create file operation"),
        }

        for path in ["./src/one.rs", "./src/two.rs"] {
            runtime
                .notify(
                    "panel:event:neotree",
                    serde_json::json!({
                        "action": "Tab",
                        "row": { "path": path, "kind": "file" },
                    }),
                )
                .await
                .unwrap();
        }
        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({
                    "action": "d",
                    "row": { "path": "./src/two.rs", "kind": "file" },
                }),
            )
            .await
            .unwrap();
        let delete_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackConfirmation {
                handle,
                title,
                message,
                owner,
                options,
            } => {
                assert_eq!(owner, "neotree");
                assert_eq!(title, "Confirm delete");
                assert_eq!(
                    message,
                    "Permanently delete selected items. This cannot be undone."
                );
                assert!(options.rows.is_empty());
                assert!(options.accept_label.is_none());
                assert!(options.destructive);
                handle
            }
            _ => panic!("expected Neo-tree delete confirmation"),
        };
        let accept = serde_json::from_value(serde_json::json!({
            "id": "accept",
            "label": "Accept",
        }))
        .unwrap();
        runtime
            .notify_picker(delete_handle, PickerCallback::Selected(accept))
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::FileOperation { operation, .. } => {
                assert_eq!(operation["kind"], "delete");
                assert_eq!(
                    operation["paths"],
                    serde_json::json!(["./src/one.rs", "./src/two.rs"])
                );
            }
            _ => panic!("expected Neo-tree delete file operation"),
        }
    }

    #[tokio::test]
    async fn neotree_selects_a_new_file_after_refreshing_its_parent() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();
        while let Some(request) = runtime.try_recv_request() {
            if let PluginRequest::GetGitStatus { request_id, .. } = request {
                runtime
                    .resolve_request(
                        request_id,
                        json!({
                            "root":null,"statuses":[],"status_index":{},"error":null
                        }),
                    )
                    .await
                    .unwrap();
            }
        }

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({
                    "action": "a",
                    "row": { "path": "./src", "kind": "directory" },
                }),
            )
            .await
            .unwrap();
        let create_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackInput { handle, .. } => handle,
            _ => panic!("expected Neo-tree create prompt"),
        };
        runtime
            .notify_composer(
                create_handle,
                ComposerCallback::Submitted("generated.rs".to_string()),
            )
            .unwrap();
        let operation_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::FileOperation {
                operation,
                request_id,
            } => {
                assert_eq!(
                    operation,
                    serde_json::json!({
                        "kind": "create",
                        "path": "./src/generated.rs",
                    })
                );
                request_id
            }
            _ => panic!("expected Neo-tree create file operation"),
        };

        runtime
            .resolve_request(
                operation_request_id,
                serde_json::json!({
                    "ok": true,
                    "error": null,
                    "undo_supported": false,
                    "created": ["src/generated.rs"],
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message))
                if message == "Neo-tree create complete"
        ));
        let root_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ListDirectory { path, request_id } => {
                assert_eq!(path, ".");
                request_id
            }
            _ => panic!("expected Neo-tree root refresh"),
        };
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::GetGitStatus { path, .. } if path == "."
        ));

        runtime
            .resolve_request(
                root_request_id,
                serde_json::json!({
                    "path": ".",
                    "entries": [
                        { "name": "src", "path": "./src", "kind": "directory" },
                    ],
                    "error": null,
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::WatchDirectory { path, .. } if path == "."
        ));
        let src_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ListDirectory { path, request_id } => {
                assert_eq!(path, "./src");
                request_id
            }
            _ => panic!("expected created file parent refresh"),
        };
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanel { .. }
        ));

        runtime
            .resolve_request(
                src_request_id,
                serde_json::json!({
                    "path": "./src",
                    "entries": [
                        { "name": "generated.rs", "path": "./src/generated.rs", "kind": "file" },
                    ],
                    "error": null,
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::WatchDirectory { path, .. } if path == "./src"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePanel { .. }
        ));
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SelectPanelRow { id, row_id } => {
                assert_eq!(id, "neotree");
                assert_eq!(row_id, "./src/generated.rs");
            }
            _ => panic!("expected Neo-tree to select the created file"),
        }
    }

    #[tokio::test]
    async fn neotree_handles_optional_selection_and_nullable_file_operation_errors() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();

        runtime
            .notify(
                "panel:event:neotree",
                serde_json::json!({ "action": "a", "row": null }),
            )
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        for (error, expected) in [
            (
                serde_json::Value::Null,
                "Neo-tree create failed: unknown error",
            ),
            (
                serde_json::json!("permission denied"),
                "Neo-tree create failed: permission denied",
            ),
        ] {
            runtime
                .notify(
                    "panel:event:neotree",
                    serde_json::json!({
                        "action": "a",
                        "row": { "path": ".", "kind": "directory" },
                    }),
                )
                .await
                .unwrap();
            let handle = match ACTION_DISPATCHER.recv_request() {
                PluginRequest::OpenCallbackInput { handle, .. } => handle,
                _ => panic!("expected Neo-tree create input"),
            };
            runtime
                .notify_composer(handle, ComposerCallback::Submitted("new.rs".to_string()))
                .unwrap();
            let request_id = match ACTION_DISPATCHER.recv_request() {
                PluginRequest::FileOperation {
                    operation,
                    request_id,
                } => {
                    assert_eq!(operation["kind"], "create");
                    request_id
                }
                _ => panic!("expected typed Neo-tree create operation"),
            };
            runtime
                .resolve_request(
                    request_id,
                    serde_json::json!({ "ok": false, "error": error }),
                )
                .await
                .unwrap();
            assert!(matches!(
                ACTION_DISPATCHER.recv_request(),
                PluginRequest::Action(Action::Print(message)) if message == expected
            ));
        }
    }

    #[tokio::test]
    async fn neotree_reveals_the_active_file_and_renders_git_status() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();

        runtime.execute_command("NeoTree").await.unwrap();
        let mut cwd_request_id = None;
        let mut windows_request_id = None;
        let mut root_directory_request_id = None;
        let mut git_status_request_id = None;
        for _ in 0..7 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::GetConfig { request_id, .. } => cwd_request_id = Some(request_id),
                PluginRequest::GetWindows { request_id } => windows_request_id = Some(request_id),
                PluginRequest::ListDirectory { path, request_id } if path == "." => {
                    root_directory_request_id = Some(request_id)
                }
                PluginRequest::GetGitStatus { request_id, .. } => {
                    git_status_request_id = Some(request_id)
                }
                _ => {}
            }
        }

        runtime
            .resolve_request(
                cwd_request_id.expect("expected cwd request"),
                serde_json::json!({ "value": "/repo" }),
            )
            .await
            .unwrap();

        runtime
            .resolve_request(
                windows_request_id.expect("expected windows request"),
                serde_json::json!({
                    "windows": [{
                        "active": true,
                        "buffer_path": "/repo/src/main.rs",
                    }],
                }),
            )
            .await
            .unwrap();

        assert!(
            !drain_collect()
                .iter()
                .any(|request| matches!(request, PluginRequest::ListDirectory { .. })),
            "revealing the active file should reuse the pending root listing"
        );

        runtime
            .resolve_request(
                root_directory_request_id.expect("expected root directory request"),
                serde_json::json!({
                    "path": ".",
                    "entries": [
                        { "name": "src", "path": "./src", "kind": "directory" },
                    ],
                    "error": null,
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WatchDirectory { path, watch_id, .. } => {
                assert_eq!(path, ".");
                assert_eq!(watch_id, 700);
            }
            _ => panic!("unexpected plugin request"),
        }
        let src_directory_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ListDirectory { path, request_id } => {
                assert_eq!(path, "./src");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows.len(), 3);
                assert!(rows[1].expanded.unwrap_or(false));
                assert_eq!(rows[2].id, "notice:./src");
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .resolve_request(
                src_directory_request_id,
                serde_json::json!({
                    "path": "./src",
                    "entries": [
                        { "name": "main.rs", "path": "./src/main.rs", "kind": "file" },
                    ],
                    "error": null,
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WatchDirectory { path, watch_id, .. } => {
                assert_eq!(path, "./src");
                assert_eq!(watch_id, 701);
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows[2].id, "./src/main.rs");
                assert_eq!(rows[1].segments[0].text, "  ");
                assert_eq!(rows[1].segments[1].text, "  ");
                assert_eq!(rows[2].segments[0].text, "  ");
                assert_eq!(rows[2].segments[1].text, "  ");
                assert_eq!(rows[2].segments[2].text, "└ ");
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::SelectPanelRow { id, row_id } => {
                assert_eq!(id, "neotree");
                assert_eq!(row_id, "./src/main.rs");
            }
            _ => panic!("unexpected plugin request"),
        }

        runtime
            .resolve_request(
                git_status_request_id.expect("expected git status request"),
                serde_json::json!({
                    "root": "/repo",
                    "statuses": [{
                        "path": "src/main.rs",
                        "absolute_path": "/repo/src/main.rs",
                        "status": "modified",
                    }],
                    "status_index": {
                        "/repo": "modified",
                        "/repo/src": "modified",
                        "/repo/src/main.rs": "modified",
                    },
                    "error": null,
                }),
            )
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                assert_eq!(rows[2].right_segments[0].text, "");
                assert!(rows[2].right_segments[0].semantic.is_some());
            }
            _ => panic!("unexpected plugin request"),
        }
    }

    #[tokio::test]
    async fn neotree_renders_a_large_git_status_listing_within_the_instruction_budget() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();

        let mut directory_request = None;
        let mut status_request = None;
        for _ in 0..7 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::ListDirectory { path, request_id } => {
                    assert_eq!(path, ".");
                    directory_request = Some(request_id);
                }
                PluginRequest::GetGitStatus { path, request_id } => {
                    assert_eq!(path, ".");
                    status_request = Some(request_id);
                }
                _ => {}
            }
        }

        let mut entries = (0..120)
            .map(|index| {
                serde_json::json!({
                    "name": format!("dir-{index:03}"),
                    "path": format!("./dir-{index:03}"),
                    "kind": "directory",
                })
            })
            .collect::<Vec<_>>();
        entries.push(serde_json::json!({
            "name": "tracked.rs",
            "path": "./tracked.rs",
            "kind": "file",
        }));
        runtime
            .resolve_request(
                directory_request.expect("expected root directory request"),
                serde_json::json!({ "path": ".", "entries": entries, "error": null }),
            )
            .await
            .unwrap();
        drain_requests();

        let mut statuses = Vec::new();
        for index in 0..120 {
            for (offset, status) in [
                "ignored",
                "untracked",
                "modified",
                "added",
                "deleted",
                "renamed",
                "conflict",
                "staged",
            ]
            .into_iter()
            .enumerate()
            {
                statuses.push(serde_json::json!({
                    "path": format!("dir-{index:03}/nested/file-{offset}.rs"),
                    "absolute_path": format!("/repo/dir-{index:03}/nested/file-{offset}.rs"),
                    "status": status,
                }));
            }
        }
        statuses.push(serde_json::json!({
            "path": "tracked.rs",
            "absolute_path": "/repo/tracked.rs",
            "status": "modified",
        }));
        let status_index = crate::editor::git_status_index(&statuses, "/repo");

        runtime
            .resolve_request(
                status_request.expect("expected git status request"),
                serde_json::json!({
                    "root": "/repo",
                    "statuses": statuses,
                    "status_index": status_index,
                    "error": null,
                }),
            )
            .await
            .unwrap();

        let rows = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                rows
            }
            _ => panic!("expected neotree panel update"),
        };
        assert_eq!(rows.len(), 122);
        assert!(rows[0].right_segments.is_empty());
        assert!(rows[1..121]
            .iter()
            .all(|row| row.right_segments[0].text == ""));
        assert_eq!(rows[121].right_segments[0].text, "");
    }

    #[tokio::test]
    async fn neotree_virtualizes_large_visible_listings_within_the_instruction_budget() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();

        let mut directory_request = None;
        for _ in 0..7 {
            if let PluginRequest::ListDirectory { path, request_id } =
                ACTION_DISPATCHER.recv_request()
            {
                assert_eq!(path, ".");
                directory_request = Some(request_id);
            }
        }

        let entries = (0..1_000)
            .map(|index| {
                serde_json::json!({
                    "name": format!("file-{index:04}.rlib"),
                    "path": format!("./file-{index:04}.rlib"),
                    "kind": "file",
                })
            })
            .collect::<Vec<_>>();
        runtime
            .resolve_request(
                directory_request.expect("expected root directory request"),
                serde_json::json!({
                    "path": ".",
                    "entries": entries,
                    "truncated": false,
                    "error": null,
                }),
            )
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WatchDirectory { path, .. } => assert_eq!(path, "."),
            _ => panic!("expected neotree directory watch"),
        }
        let model = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdateTreePanel { id, model } => {
                assert_eq!(id, "neotree");
                model
            }
            _ => panic!("expected virtualized Neo-tree panel update"),
        };
        assert_eq!(model.len(), 1_001);
        assert_eq!(model.row(1_000).unwrap().id, "./file-0999.rlib");
    }

    #[tokio::test]
    async fn neotree_renders_git_status_for_a_filesystem_root_repository() {
        drain_requests();

        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("neotree").await.unwrap();
        runtime.execute_command("NeoTree").await.unwrap();

        let mut directory_request = None;
        let mut status_request = None;
        for _ in 0..7 {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::ListDirectory { path, request_id } => {
                    assert_eq!(path, ".");
                    directory_request = Some(request_id);
                }
                PluginRequest::GetGitStatus { path, request_id } => {
                    assert_eq!(path, ".");
                    status_request = Some(request_id);
                }
                _ => {}
            }
        }

        runtime
            .resolve_request(
                directory_request.expect("expected root directory request"),
                serde_json::json!({
                    "path": ".",
                    "entries": [{ "name": "src", "path": "./src", "kind": "directory" }],
                    "error": null,
                }),
            )
            .await
            .unwrap();
        drain_requests();

        let statuses = [serde_json::json!({
            "path": "src/main.rs",
            "absolute_path": "/src/main.rs",
            "status": "modified",
        })];
        let status_index = crate::editor::git_status_index(&statuses, "/");

        runtime
            .resolve_request(
                status_request.expect("expected git status request"),
                serde_json::json!({
                    "root": "/",
                    "statuses": statuses,
                    "status_index": status_index,
                    "error": null,
                }),
            )
            .await
            .unwrap();

        let rows = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePanel { id, rows } => {
                assert_eq!(id, "neotree");
                rows
            }
            _ => panic!("expected neotree panel update"),
        };
        assert_eq!(rows.len(), 2);
        assert!(rows[0].right_segments.is_empty());
        assert_eq!(rows[1].right_segments[0].text, "");
    }

    #[tokio::test]
    async fn theme_browser_command_and_aliases_open_the_editor_picker() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("theme_browser").await.unwrap();

        runtime.execute_command("ThemeBrowser").await.unwrap();
        let PluginRequest::Action(Action::ThemeBrowser(crate::action::ThemeBrowserAction::Open(
            Some(handle),
        ))) = ACTION_DISPATCHER.recv_request()
        else {
            panic!("expected the editor-owned theme picker");
        };
        assert_eq!(
            runtime.picker_plugin(handle).as_deref(),
            Some("theme_browser")
        );
        let command = runtime
            .registered_commands()
            .into_iter()
            .find(|command| command.name == "ThemeBrowser")
            .unwrap();
        assert_eq!(command.metadata.aliases, ["colorscheme", "theme"]);
        runtime.unload_plugin("theme_browser").unwrap();
        assert!(
            matches!(ACTION_DISPATCHER.recv_request(), PluginRequest::ClosePicker { id } if id == handle.get())
        );
    }

    #[tokio::test]
    async fn callback_pickers_are_owner_isolated_and_cleaned_up() {
        drain_requests();

        let source = |command: &str, prefix: &str| {
            format!(
                r#"
local red = require("red")
red.command {{
    name = "{command}",
    run = function(ctx)
        ctx.ui.picker {{
            title = "Items",
            items = {{ {{ id = "one", label = "One" }} }},
            selected = function(item) ctx.ui.message("{prefix}:" .. item.id) end,
        }}
    end,
}}
"#
            )
        };

        let mut runtime = Runtime::new();
        runtime
            .load_lua_at("first", "init.lua", &source("FirstPicker", "first"))
            .unwrap();
        runtime
            .load_lua_at("second", "init.lua", &source("SecondPicker", "second"))
            .unwrap();

        runtime.execute_command("FirstPicker").await.unwrap();
        let (first_handle, first_item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, items, .. } => (handle, items[0].clone()),
            _ => panic!("expected first callback picker"),
        };
        runtime.execute_command("SecondPicker").await.unwrap();
        let (second_handle, second_item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, items, .. } => (handle, items[0].clone()),
            _ => panic!("expected second callback picker"),
        };
        assert_ne!(first_handle, second_handle);

        runtime
            .notify_picker(second_handle, PickerCallback::Selected(second_item))
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "second:one"
        ));
        runtime
            .notify_picker(first_handle, PickerCallback::Selected(first_item))
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "first:one"
        ));

        runtime.execute_command("FirstPicker").await.unwrap();
        let stale_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected callback picker before unload"),
        };
        runtime.unload_plugin("first").unwrap();
        assert!(!runtime
            .notify_picker(stale_handle, PickerCallback::Cancelled)
            .unwrap());
    }

    #[tokio::test]
    async fn callback_composers_are_one_shot_and_cleaned_up() {
        drain_requests();
        let source = r#"
local red = require("red")
red.command {
    name = "ScopedComposer",
    run = function(ctx)
        ctx.ui.open_composer("Prompt", "draft", { "recent" }, {
            submitted = function(prompt) ctx.ui.message("submitted:" .. prompt) end,
            cancelled = function() ctx.ui.message("cancelled") end,
        })
    end,
}
"#;
        let mut runtime = Runtime::new();
        runtime.load_lua_at("owner", "init.lua", source).unwrap();

        runtime.execute_command("ScopedComposer").await.unwrap();
        let submitted_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackComposer {
                owner,
                handle,
                title,
                query,
                history,
            } => {
                assert_eq!(owner, "owner");
                assert_eq!(title.as_deref(), Some("Prompt"));
                assert_eq!(query, "draft");
                assert_eq!(history, ["recent"]);
                handle
            }
            _ => panic!("expected callback composer"),
        };
        assert!(runtime
            .notify_composer(
                submitted_handle,
                ComposerCallback::Submitted("exact".to_string()),
            )
            .unwrap());
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "submitted:exact"
        ));
        assert!(!runtime
            .notify_composer(submitted_handle, ComposerCallback::Cancelled)
            .unwrap());

        runtime.execute_command("ScopedComposer").await.unwrap();
        let cancelled_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackComposer { handle, .. } => handle,
            _ => panic!("expected callback composer"),
        };
        assert!(runtime
            .notify_composer(cancelled_handle, ComposerCallback::Cancelled)
            .unwrap());
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "cancelled"
        ));

        runtime.execute_command("ScopedComposer").await.unwrap();
        let stale_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackComposer { handle, .. } => handle,
            _ => panic!("expected callback composer"),
        };
        runtime.unload_plugin("owner").unwrap();
        assert!(!runtime
            .notify_composer(stale_handle, ComposerCallback::Cancelled)
            .unwrap());
    }

    #[tokio::test]
    async fn plugin_state_keeps_nested_closures_inside_their_generation() {
        let source = r#"
            pub fn activate() {
                let label="persisted";
                red::state_set("record",Json { label: ||label });
                red::add_command("ReadLabel",read_label);
            }
            fn read_label() {
                let get: fn() -> String =red::state("record").label;
                red::execute("Print", get());
            }
            fn state_export()->Json { red::state("record") }
        "#;
        let mut runtime = Runtime::new();
        runtime.load_plugin("owner", source).await.unwrap();
        let err = runtime
            .load_plugin("owner", "fn state_import(value: Json) {}")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("previous plugin generation"),
            "{err}"
        );
        runtime.execute_command("ReadLabel").await.unwrap();
        assert!(
            matches!(runtime.try_recv_request(),Some(PluginRequest::Action(Action::Print(msg))) if msg=="persisted")
        );
        runtime
            .load_plugin("owner", "fn activate() {}")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_retained_picker_closure_survives_only_a_failed_reload() {
        let source = r#"
local red = require("red")
local label = "original"
red.command {
    name = "Pick",
    run = function(ctx)
        ctx.ui.picker {
            title = "Items",
            items = { { id = "row", label = "Row" } },
            cancelled = function() ctx.ui.message(label) end,
        }
    end,
}
"#;
        let mut runtime = Runtime::new();
        runtime.load_lua_at("owner", "init.lua", source).unwrap();
        for succeeds in [false, true] {
            runtime.execute_command("Pick").await.unwrap();
            let Some(PluginRequest::OpenCallbackPicker { handle, .. }) = runtime.try_recv_request()
            else {
                panic!("missing picker");
            };
            let replacement = if succeeds {
                source
            } else {
                r#"
require("red").lifecycle("activate", function(ctx)
    ctx.ui.message("partial")
    error("plugin failed")
end)
"#
            };
            assert_eq!(
                runtime
                    .load_lua_at("owner", "init.lua", replacement)
                    .is_ok(),
                succeeds
            );
            if succeeds {
                assert!(matches!(
                    runtime.try_recv_request(),
                    Some(PluginRequest::ClosePicker { id }) if id == handle.get()
                ));
            }
            assert!(runtime.try_recv_request().is_none());
            assert_eq!(
                runtime
                    .notify_picker(handle, PickerCallback::Cancelled)
                    .unwrap(),
                !succeeds
            );
            if !succeeds {
                assert!(
                    matches!(runtime.try_recv_request(),Some(PluginRequest::Action(Action::Print(msg))) if msg=="original")
                );
            }
        }
    }

    #[tokio::test]
    async fn callback_picker_handles_from_an_old_plugin_generation_are_stale() {
        drain_requests();
        let source = r#"
local red = require("red")
red.command {
    name = "OpenGenerationPicker",
    run = function(ctx)
        ctx.ui.picker {
            title = "Items",
            items = { { id = "one", label = "One" } },
            cancelled = function() ctx.ui.message("cancelled") end,
        }
    end,
}
"#;
        let mut runtime = Runtime::new();
        runtime.load_lua_at("owner", "init.lua", source).unwrap();
        runtime
            .execute_command("OpenGenerationPicker")
            .await
            .unwrap();
        let stale_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected callback picker"),
        };

        runtime.load_lua_at("owner", "init.lua", source).unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::ClosePicker { id } if id == stale_handle.get()
        ));
        assert!(!runtime
            .notify_picker(stale_handle, PickerCallback::Cancelled)
            .unwrap());
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn callback_picker_rejects_non_function_handlers_before_publishing_dialog() {
        drain_requests();
        let mut runtime = Runtime::new();
        let error = runtime
            .load_lua_at(
                "invalid-picker",
                "init.lua",
                r#"
local red = require("red")
red.lifecycle("activate", function(ctx)
    ctx.ui.picker {
        title = "Items",
        items = { { id = "one", label = "One" } },
        selected = "not a callback",
    }
end)
"#,
            )
            .unwrap_err()
            .to_string();

        assert!(error.contains("to function"));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn terminal_picker_handler_is_consumed_before_callback_failure() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "failing-picker",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "FailingPicker",
    run = function(ctx)
        ctx.ui.picker {
            title = "Items",
            items = { { id = "one", label = "One" } },
            selected = function() error("plugin failed") end,
        }
    end,
}
"#,
            )
            .unwrap();
        runtime.execute_command("FailingPicker").await.unwrap();
        let (handle, item) = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, items, .. } => (handle, items[0].clone()),
            _ => panic!("expected callback picker"),
        };

        assert!(runtime
            .notify_picker(handle, PickerCallback::Selected(item.clone()))
            .is_err());
        assert!(!runtime
            .notify_picker(handle, PickerCallback::Selected(item))
            .unwrap());
    }

    #[tokio::test]
    async fn lsp_symbols_annotations_preserve_all_command_discovery_metadata() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        let commands = runtime.registered_commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.name.as_str())
                .collect::<Vec<_>>(),
            ["LspDocumentSymbols", "LspReferences", "LspWorkspaceSymbols"]
        );
        let document = &commands[0];
        assert_eq!(document.plugin, "lsp_symbols");
        assert_eq!(
            document.metadata.title.as_deref(),
            Some("Show document symbols")
        );
        assert_eq!(document.metadata.category.as_deref(), Some("LSP"));
        assert_eq!(
            document.metadata.description.as_deref(),
            Some("Find symbols in the current document")
        );
        assert_eq!(document.metadata.aliases, ["outline", "symbols"]);
        assert_eq!(commands[1].metadata.aliases, ["usages", "references"]);
        assert_eq!(commands[2].metadata.aliases, ["symbols"]);
        assert_eq!(document.metadata.scope, CommandScope::Global);
        assert_eq!(commands[1].metadata.scope, CommandScope::Editor);
        assert_eq!(commands[2].metadata.scope, CommandScope::Global);
    }

    #[tokio::test]
    async fn lsp_symbols_requests_document_symbols_and_opens_picker() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        let (handle, request_id) = request_document_symbols(&mut runtime).await;
        runtime
            .resolve_request(request_id, sample_symbol_payload())
            .await
            .unwrap();

        let items = received_document_symbols(handle);
        assert_eq!(items[0].label, "main");
        assert_eq!(items[0].annotation.as_deref(), Some("fn()"));
        assert_eq!(items[0].detail.as_deref(), Some("5:4"));
        assert_eq!(items[0].kind.as_deref(), Some("Function"));
        assert_eq!(items[0].data["tree"], true);
        assert_eq!(items[0].data["symbol"]["id"], "root:0:main");
        assert_eq!(
            items[0].data["symbol"]["parent_id"],
            serde_json::Value::Null
        );
        assert_eq!(
            runtime.picker_plugin(handle).as_deref(),
            Some("lsp_symbols")
        );
    }

    #[tokio::test]
    async fn lsp_document_symbols_preserve_nested_picker_tree_metadata() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        let (handle, request_id) = request_document_symbols(&mut runtime).await;
        let mut payload = sample_symbol_payload();
        let mut child = payload["symbols"][0].clone();
        child["id"] = serde_json::json!("root:0:main:0:helper");
        child["parent_id"] = serde_json::json!("root:0:main");
        child["name"] = serde_json::json!("helper");
        child["depth"] = serde_json::json!(1);
        child["selection_range"]["start"]["line"] = serde_json::json!(12);
        payload["symbols"].as_array_mut().unwrap().push(child);

        runtime.resolve_request(request_id, payload).await.unwrap();
        let items = received_document_symbols(handle);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].data["tree"], true);
        assert_eq!(items[0].data["symbol"]["id"], "root:0:main");
        assert_eq!(items[1].label, "helper");
        assert_eq!(items[1].detail.as_deref(), Some("13:4"));
        assert_eq!(items[1].data["tree"], true);
        assert_eq!(items[1].data["symbol"]["id"], "root:0:main:0:helper");
        assert_eq!(items[1].data["symbol"]["parent_id"], "root:0:main");
    }

    #[tokio::test]
    async fn lsp_document_symbols_warns_when_no_symbols_are_available() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        let (handle, request_id) = request_document_symbols(&mut runtime).await;
        runtime
            .resolve_request(request_id, sample_symbol_payload_with_count(0))
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::ClosePicker { id } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::PrintWarning(message))
                if message == "No document symbols found"
        ));
    }

    #[tokio::test]
    async fn lsp_symbols_batches_pathological_document_symbol_results() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        let (handle, request_id) = request_document_symbols(&mut runtime).await;
        runtime
            .resolve_request(request_id, sample_symbol_payload_with_count(4_097))
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status }
                if id == handle.get() && status.as_deref() == Some("Loading 0/4097 symbols")
        ));

        let mut final_items = Vec::new();
        let mut final_status = None;
        let mut still_busy = true;
        for _ in 0..80 {
            let callbacks = runtime.poll_timer_callbacks();
            assert!(!callbacks.is_empty(), "expected a pending symbol batch");
            for callback in callbacks {
                if let PluginRequest::TimeoutCallback { timer_id } = callback {
                    runtime
                        .notify(
                            "timeout:callback",
                            serde_json::json!({ "timer_id": timer_id }),
                        )
                        .await
                        .unwrap();
                }
            }
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::UpdatePickerItems { id, items } => {
                        assert_eq!(id, handle.get());
                        final_items = items;
                    }
                    PluginRequest::UpdatePickerStatus { id, status } => {
                        assert_eq!(id, handle.get());
                        final_status = status;
                    }
                    PluginRequest::UpdatePickerBusy { id, busy } => {
                        assert_eq!(id, handle.get());
                        still_busy = busy;
                    }
                    _ => panic!("unexpected request while batching document symbols"),
                }
            }
            if final_items.len() == 4_096 {
                break;
            }
        }

        assert_eq!(final_items.len(), 4_096);
        assert_eq!(final_items[4_095].label, "symbol_4095");
        assert_eq!(final_items[4_095].detail.as_deref(), Some("4096:4"));
        assert_eq!(
            final_status.as_deref(),
            Some("4096 symbols (results truncated: first 4096 of 4097)")
        );
        assert!(!still_busy);

        let timeout_count = runtime.pending_timeout_count();
        runtime.execute_command("LspDocumentSymbols").await.unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ClosePicker { id } => assert_eq!(id, handle.get()),
            _ => panic!("expected the previous document-symbol picker to close"),
        }
        let (second_handle, request_id) = pending_document_symbols();
        runtime
            .resolve_request(request_id, sample_symbol_payload_with_count(65))
            .await
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);

        runtime
            .notify_picker(second_handle, PickerCallback::Cancelled)
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count);
        assert!(runtime.picker_plugin(second_handle).is_none());
        assert!(!runtime
            .notify_picker(second_handle, PickerCallback::Cancelled)
            .unwrap());
    }

    #[tokio::test]
    async fn lsp_references_waits_for_active_server_progress_before_requesting() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;
        notify_lsp_symbols_progress(&mut runtime, "begin").await;

        runtime.execute_command("LspReferences").await.unwrap();
        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                handle,
                items,
                options,
                ..
            } => {
                assert!(items.is_empty());
                assert_eq!(
                    options.status.as_deref(),
                    Some("Waiting for language server…")
                );
                assert!(options.busy);
                handle
            }
            _ => panic!("expected waiting references picker"),
        };
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        notify_lsp_symbols_progress(&mut runtime, "end").await;
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status: Some(status) }
                if id == handle.get() && status == "Fetching references…"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::References {
                include_declaration: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn lsp_references_warns_after_a_final_empty_result() {
        drain_requests();
        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        runtime.execute_command("LspReferences").await.unwrap();
        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected references loading picker"),
        };
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::References { request_id, .. } => request_id,
            _ => panic!("expected references request"),
        };
        runtime
            .resolve_request(request_id, sample_reference_payload_with_count(0))
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::ClosePicker { id } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::PrintWarning(message))
                if message == "No references found"
        ));
    }

    #[tokio::test]
    async fn lsp_references_retries_empty_and_timed_out_results_after_progress() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        runtime.execute_command("LspReferences").await.unwrap();
        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected references loading picker"),
        };
        let first_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::References { request_id, .. } => request_id,
            _ => panic!("expected references request"),
        };
        notify_lsp_symbols_progress(&mut runtime, "begin").await;
        runtime
            .resolve_request(first_request, sample_reference_payload_with_count(0))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status: Some(status) }
                if id == handle.get() && status == "Waiting for language server…"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));

        notify_lsp_symbols_progress(&mut runtime, "end").await;
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));
        let second_request = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::References { request_id, .. } => request_id,
            _ => panic!("expected retried references request"),
        };

        notify_lsp_symbols_progress(&mut runtime, "begin").await;
        runtime
            .resolve_request(
                second_request,
                serde_json::json!({
                    "ok": false,
                    "error": "LSP request timed out after 30s",
                }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status: Some(status) }
                if id == handle.get() && status == "Waiting for language server…"
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));

        notify_lsp_symbols_progress(&mut runtime, "end").await;
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::References { .. }
        ));
        assert!(runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap());
    }

    #[tokio::test]
    async fn lsp_symbols_batches_pathological_reference_results() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        runtime.execute_command("LspReferences").await.unwrap();
        let reference_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                handle,
                title,
                items,
                options,
                ..
            } => {
                assert_eq!(title.as_deref(), Some("References"));
                assert!(items.is_empty());
                assert_eq!(options.status.as_deref(), Some("Fetching references…"));
                assert!(options.busy);
                assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
                handle
            }
            _ => panic!("expected references loading picker"),
        };
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::References {
                request_id,
                include_declaration,
            } => {
                assert!(include_declaration);
                request_id
            }
            _ => panic!("expected references request"),
        };
        runtime
            .resolve_request(request_id, sample_reference_payload_with_count(4_097))
            .await
            .unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerStatus { id, status } => {
                assert_eq!(id, reference_handle.get());
                assert_eq!(status.as_deref(), Some("Loading 0/4097 references"));
            }
            _ => panic!("expected references loading status"),
        }

        let mut final_items = Vec::new();
        let mut final_status = None;
        let mut busy = true;
        for _ in 0..80 {
            let callbacks = runtime.poll_timer_callbacks();
            assert!(!callbacks.is_empty(), "expected a pending reference batch");
            for callback in callbacks {
                if let PluginRequest::TimeoutCallback { timer_id } = callback {
                    runtime
                        .notify(
                            "timeout:callback",
                            serde_json::json!({ "timer_id": timer_id }),
                        )
                        .await
                        .unwrap();
                }
            }
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::UpdatePickerItems { id, items } => {
                        assert_eq!(id, reference_handle.get());
                        final_items = items;
                    }
                    PluginRequest::UpdatePickerStatus { id, status } => {
                        assert_eq!(id, reference_handle.get());
                        final_status = status;
                    }
                    PluginRequest::UpdatePickerBusy {
                        id,
                        busy: next_busy,
                    } => {
                        assert_eq!(id, reference_handle.get());
                        busy = next_busy;
                    }
                    _ => panic!("unexpected request while batching references"),
                }
            }
            if final_items.len() == 4_096 {
                break;
            }
        }

        assert_eq!(final_items.len(), 4_096);
        assert_eq!(final_items[4_095].label, "reference_4095.rs:4096:2");
        assert_eq!(final_items[4_095].annotation.as_deref(), Some("src"));
        assert_eq!(
            final_items[4_095]
                .data
                .get("search_path")
                .and_then(serde_json::Value::as_str),
            Some("src/reference_4095.rs:4096:2")
        );
        assert_eq!(
            final_status.as_deref(),
            Some("4096 references (results truncated: first 4096 of 4097)")
        );
        assert!(!busy);
        assert!(runtime.poll_timer_callbacks().is_empty());
        assert!(runtime
            .notify_picker(reference_handle, PickerCallback::Cancelled)
            .unwrap());
    }

    #[tokio::test]
    async fn lsp_symbols_workspace_query_updates_picker() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;
        let timeout_count = runtime.pending_timeout_count();

        runtime
            .execute_command("LspWorkspaceSymbols")
            .await
            .unwrap();

        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker {
                handle,
                title,
                options,
                ..
            } => {
                assert_eq!(title.as_deref(), Some("Workspace Symbols"));
                assert!(!options.external_filter);
                assert!(options.busy);
                assert_eq!(options.item_layout, crate::ui::PickerItemLayout::LabelFirst);
                handle
            }
            _ => panic!("unexpected plugin request"),
        };
        let initial_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WorkspaceSymbols { request_id, query } => {
                assert_eq!(query, "");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };

        runtime
            .notify_picker(handle, PickerCallback::Query("mai".to_string()))
            .unwrap();
        runtime
            .notify_picker(handle, PickerCallback::Query("main".to_string()))
            .unwrap();
        assert_eq!(runtime.pending_timeout_count(), timeout_count + 1);
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        runtime
            .resolve_request(initial_request_id, sample_symbol_payload_with_count(2))
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        tokio::time::sleep(Duration::from_millis(120)).await;
        let callbacks = runtime.poll_timer_callbacks();
        assert_eq!(callbacks.len(), 1);
        let PluginRequest::TimeoutCallback { timer_id } = &callbacks[0] else {
            panic!("expected workspace-symbol debounce timeout");
        };
        runtime
            .notify(
                "timeout:callback",
                serde_json::json!({ "timer_id": timer_id }),
            )
            .await
            .unwrap();

        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status }
                if id == handle.get() && status.as_deref() == Some("Searching workspace symbols")
        ));

        let query_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WorkspaceSymbols { request_id, query } => {
                assert_eq!(query, "main");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };

        runtime
            .resolve_request(query_request_id, sample_symbol_payload())
            .await
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } => {
                assert_eq!(id, handle.get());
                assert_eq!(items[0].label, "main");
                assert_eq!(items[0].kind.as_deref(), Some("Function"));
                assert_eq!(items[0].detail.as_deref(), Some("src/main.rs:5:4"));
                assert_eq!(items[0].data["tree"], false);
            }
            _ => panic!("unexpected plugin request"),
        }
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerStatus { id, status } => {
                assert_eq!(id, handle.get());
                assert_eq!(status.as_deref(), Some("1 symbols"));
            }
            _ => panic!("unexpected plugin request"),
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get()
        ));

        runtime
            .notify_picker(handle, PickerCallback::Query("later".to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        let callbacks = runtime.poll_timer_callbacks();
        assert_eq!(callbacks.len(), 1);
        let PluginRequest::TimeoutCallback { timer_id } = &callbacks[0] else {
            panic!("expected workspace-symbol debounce timeout");
        };
        runtime
            .notify(
                "timeout:callback",
                serde_json::json!({ "timer_id": timer_id }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, status }
                if id == handle.get() && status.as_deref() == Some("Searching workspace symbols")
        ));
        let late_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WorkspaceSymbols { request_id, query } => {
                assert_eq!(query, "later");
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();
        runtime
            .resolve_request(late_request_id, sample_symbol_payload())
            .await
            .unwrap();
        assert!(runtime.picker_plugin(handle).is_none());
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    /// Opens the workspace-symbol picker, answers its empty query with `payload`,
    /// and runs the batches until the picker settles.
    async fn settle_workspace_symbols(
        payload: serde_json::Value,
    ) -> (Vec<crate::ui::PickerItem>, Option<String>) {
        drain_requests();
        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;
        runtime
            .execute_command("LspWorkspaceSymbols")
            .await
            .unwrap();
        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected workspace-symbol picker"),
        };
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WorkspaceSymbols { request_id, query } => {
                assert_eq!(query, "");
                request_id
            }
            _ => panic!("expected initial workspace-symbol request"),
        };

        assert!(runtime.resolve_request(request_id, payload).await.unwrap());

        let mut final_items = Vec::new();
        let mut final_status = None;
        let mut busy = true;
        for _ in 0..80 {
            while let Some(request) = ACTION_DISPATCHER.try_recv_request() {
                match request {
                    PluginRequest::UpdatePickerItems { id, items } => {
                        assert_eq!(id, handle.get());
                        final_items = items;
                    }
                    PluginRequest::UpdatePickerStatus { id, status } => {
                        assert_eq!(id, handle.get());
                        final_status = status;
                    }
                    PluginRequest::UpdatePickerBusy {
                        id,
                        busy: next_busy,
                    } => {
                        assert_eq!(id, handle.get());
                        busy = next_busy;
                    }
                    _ => panic!("unexpected request while batching workspace symbols"),
                }
            }
            if !busy {
                break;
            }
            for callback in runtime.poll_timer_callbacks() {
                if let PluginRequest::TimeoutCallback { timer_id } = callback {
                    runtime
                        .notify(
                            "timeout:callback",
                            serde_json::json!({ "timer_id": timer_id }),
                        )
                        .await
                        .unwrap();
                }
            }
        }
        assert!(!busy);
        assert!(runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap());
        (final_items, final_status)
    }

    #[tokio::test]
    async fn lsp_symbols_workspace_symbols_survive_results_larger_than_the_picker() {
        // An uncapped empty-query response, as typescript-language-server sends for a
        // large project. Retaining all of it once more exhausted the plugin heap.
        let (items, status) =
            settle_workspace_symbols(sample_symbol_payload_with_count(20_000)).await;

        assert_eq!(items.len(), 4_096);
        assert_eq!(items[4_095].label, "symbol_4095");
        assert_eq!(
            status.as_deref(),
            Some("4096 symbols (results truncated: first 4096 of 20000; type to narrow)")
        );
    }

    #[tokio::test]
    async fn result_larger_than_the_plugin_heap_is_dropped_without_failing_the_plugin() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime
            .load_lua_at(
                "reader",
                "init.lua",
                r#"
local red = require("red")
red.command {
    name = "ReadAll",
    run = function(ctx)
        local text, err = ctx.buffers.text()
        ctx.ui.message(text and "loaded" or err.code)
    end,
}
red.command { name = "Ping", run = function(ctx) ctx.ui.message("pong") end }
"#,
            )
            .unwrap();
        runtime.execute_command("ReadAll").await.unwrap();
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::GetBufferText { request_id, .. } => request_id,
            _ => panic!("expected buffer text request"),
        };

        let text = "x".repeat(70 * 1024 * 1024);
        assert!(runtime
            .resolve_request(request_id, serde_json::json!({ "text": text }))
            .await
            .unwrap());

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::PluginResultDropped {
                plugin,
                request,
                needed,
                available,
            } => {
                assert_eq!(plugin, "reader");
                assert_eq!(request, "GetBufferText");
                assert!(needed > 70 * 1024 * 1024, "{needed}");
                assert!(available < needed, "{available} < {needed}");
            }
            _ => panic!("expected the dropped result to be reported"),
        }
        // The waiting command resumes with an error it can handle.
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "result_too_large"
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        assert_eq!(runtime.request_plugin(request_id), None);

        runtime.execute_command("Ping").await.unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::Action(Action::Print(message)) if message == "pong"
        ));
    }

    #[test]
    fn only_workspace_edit_histories_are_trimmable() {
        let history = |scope: Option<&str>| {
            Value::Object(Arc::new(BTreeMap::from_iter(
                [("entries".to_string(), Value::Array(Arc::new(Vec::new())))]
                    .into_iter()
                    .chain(scope.map(|scope| ("scope".to_string(), Value::String(scope.into())))),
            )))
        };
        assert_eq!(
            trimmable_result_list("EditHistory", &history(Some("workspace"))),
            Some("entries")
        );
        // Unscoped results keep the shipped contract: whole or dropped, never a prefix.
        assert_eq!(
            trimmable_result_list("EditHistory", &history(Some("buffer"))),
            None
        );
        assert_eq!(trimmable_result_list("EditHistory", &history(None)), None);
        assert_eq!(
            trimmable_result_list("References", &history(None)),
            Some("references")
        );
    }

    #[test]
    fn trimmed_result_keeps_the_longest_prefix_that_fits() {
        let result = |count: usize| Value::Struct {
            type_name: "SymbolsResult".to_string(),
            fields: Arc::new(BTreeMap::from([
                ("ok".to_string(), Value::Bool(true)),
                (
                    "symbols".to_string(),
                    Value::Array(Arc::new(
                        (0..count)
                            .map(|index| Value::String(format!("symbol_{index:04}")))
                            .collect(),
                    )),
                ),
            ])),
        };
        let budget = heap_cell_size(&result(100));

        let (trimmed, kept) = trimmed_result(&result(1_000), "symbols", budget).unwrap();
        assert_eq!(kept, 100);
        assert_eq!(heap_cell_size(&trimmed), budget);
        let (_, kept) = trimmed_result(&result(1_000), "symbols", budget - 1).unwrap();
        assert_eq!(kept, 99);

        let empty = heap_cell_size(&result(0));
        assert!(trimmed_result(&result(1_000), "symbols", empty - 1).is_none());
        assert!(trimmed_result(&result(10), "references", budget).is_none());
        assert!(trimmed_result(&Value::String("text".into()), "symbols", budget).is_none());
    }

    #[tokio::test]
    async fn workspace_symbols_that_barely_fit_the_plugin_heap_are_trimmed_before_delivery() {
        // About 62 MB once decoded: it fits the 64 MiB heap, but the plugin then
        // has no room left to build picker items from it.
        let (items, status) =
            settle_workspace_symbols(sample_symbol_payload_with_count(28_000)).await;

        assert_eq!(items.len(), 4_096);
        assert_eq!(
            status.as_deref(),
            Some("4096 symbols (results truncated: first 4096 of 28000; type to narrow)")
        );
    }

    #[tokio::test]
    async fn workspace_symbols_larger_than_the_plugin_heap_are_trimmed_before_delivery() {
        // About 130 MB once decoded, twice the plugin heap, so delivering it whole
        // failed before any plugin code could trim it.
        let (items, status) =
            settle_workspace_symbols(sample_symbol_payload_with_count(60_000)).await;

        assert_eq!(items.len(), 4_096);
        assert_eq!(items[4_095].label, "symbol_4095");
        assert_eq!(
            status.as_deref(),
            Some("4096 symbols (results truncated: first 4096 of 60000; type to narrow)")
        );
    }

    #[tokio::test]
    async fn an_edit_history_larger_than_the_plugin_heap_is_trimmed_to_its_newest_entries() {
        drain_requests();
        let mut runtime = Runtime::new();
        runtime.load_bundled_plugin("agent").await.unwrap();
        drain_requests();
        runtime.execute_command("AgentHistory").await.unwrap();
        let request_id = loop {
            if let PluginRequest::EditHistory { request_id, .. } = ACTION_DISPATCHER.recv_request()
            {
                break request_id;
            }
        };
        // Far more than the plugin heap once decoded, like many whole-file rewrites.
        let line = "x".repeat(400_000);
        let entries: Vec<_> = (0..300)
            .map(|index| {
                serde_json::json!({
                    "transaction_id": format!("t{index}"),
                    "label": "edit",
                    "current": false,
                    "applied": true,
                    "origin": { "kind": "user" },
                    "file": "big.rs",
                    "age": "just now",
                    "added": 1,
                    "removed": 0,
                    "document": {
                        "path": "big.rs",
                        "lines": [{ "id": format!("t{index}:0"), "text": line, "kind": "added", "new_line": 1 }],
                        "added": 1, "removed": 0, "total_lines": 1, "truncated": false,
                    },
                })
            })
            .collect();

        assert!(runtime
            .resolve_request(
                request_id,
                serde_json::json!({ "scope": "workspace", "entries": entries, "total": 300 })
            )
            .await
            .unwrap());

        let model = loop {
            match ACTION_DISPATCHER.recv_request() {
                PluginRequest::UpdateWorkspace { model, .. } => break model,
                PluginRequest::PluginResultDropped { .. } => {
                    panic!("the history must be trimmed, not dropped")
                }
                _ => continue,
            }
        };
        let kept = model.rows.len() - 1;
        assert!((1..300).contains(&kept), "kept {kept}");
        assert_eq!(
            model.rows[0].id, "transaction:t0",
            "the newest entries are kept"
        );
        let notice: String = model.rows[kept]
            .segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect();
        assert!(
            notice.ends_with(&format!("the newest {kept} of 300")),
            "{notice}"
        );
    }

    #[tokio::test]
    async fn lsp_symbols_workspace_batch_keeps_previous_items_until_replacement_arrives() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;
        runtime
            .execute_command("LspWorkspaceSymbols")
            .await
            .unwrap();

        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected workspace-symbol picker"),
        };
        let initial_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WorkspaceSymbols { request_id, .. } => request_id,
            _ => panic!("expected initial workspace-symbol request"),
        };
        runtime
            .resolve_request(initial_request_id, sample_symbol_payload())
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerItems { id, ref items }
                if id == handle.get() && items.len() == 1
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get()
        ));

        runtime
            .notify_picker(handle, PickerCallback::Query("symbol".to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        let callbacks = runtime.poll_timer_callbacks();
        assert_eq!(callbacks.len(), 1);
        let PluginRequest::TimeoutCallback { timer_id } = &callbacks[0] else {
            panic!("expected workspace-symbol debounce timeout");
        };
        runtime
            .notify(
                "timeout:callback",
                serde_json::json!({ "timer_id": timer_id }),
            )
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: true } if id == handle.get()
        ));
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()
        ));
        let query_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::WorkspaceSymbols { request_id, query } => {
                assert_eq!(query, "symbol");
                request_id
            }
            _ => panic!("expected debounced workspace-symbol request"),
        };

        runtime
            .resolve_request(query_request_id, sample_symbol_payload_with_count(65))
            .await
            .unwrap();
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerStatus { id, ref status }
                if id == handle.get() && status.as_deref() == Some("Loading 0/65 symbols")
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());

        for expected_count in [64, 65] {
            let callbacks = runtime.poll_timer_callbacks();
            assert_eq!(callbacks.len(), 1);
            let PluginRequest::TimeoutCallback { timer_id } = &callbacks[0] else {
                panic!("expected workspace-symbol batch timeout");
            };
            runtime
                .notify(
                    "timeout:callback",
                    serde_json::json!({ "timer_id": timer_id }),
                )
                .await
                .unwrap();
            assert!(matches!(
                ACTION_DISPATCHER.recv_request(),
                PluginRequest::UpdatePickerItems { id, ref items }
                    if id == handle.get() && items.len() == expected_count
            ));
            assert!(matches!(
                ACTION_DISPATCHER.recv_request(),
                PluginRequest::UpdatePickerStatus { id, .. } if id == handle.get()
            ));
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get()
        ));
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn lsp_symbols_picker_selection_opens_symbol_location() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;
        let (handle, request_id) = request_document_symbols(&mut runtime).await;
        runtime
            .resolve_request(request_id, sample_symbol_payload())
            .await
            .unwrap();
        let item = received_document_symbols(handle).remove(0);

        runtime
            .notify_picker(handle, PickerCallback::Selected(item))
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenLocation { location, target } => {
                assert_eq!(location.path, "src/main.rs");
                assert_eq!(location.line, 4);
                assert_eq!(location.column, 3);
                assert_eq!(
                    location.column_encoding,
                    crate::plugin::LocationColumnEncoding::Utf16
                );
                assert_eq!(target, crate::plugin::OpenLocationTarget::Current);
            }
            _ => panic!("unexpected plugin request"),
        }
        assert!(runtime.picker_plugin(handle).is_none());
    }

    #[tokio::test]
    async fn lsp_symbols_reference_picker_ignores_replaced_request_and_opens_selection() {
        drain_requests();

        let mut runtime = Runtime::new();
        load_lsp_symbols(&mut runtime).await;

        runtime.execute_command("LspReferences").await.unwrap();
        let stale_handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected references loading picker"),
        };
        let stale_request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::References {
                request_id,
                include_declaration,
            } => {
                assert!(include_declaration);
                request_id
            }
            _ => panic!("unexpected plugin request"),
        };
        runtime.execute_command("LspReferences").await.unwrap();
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::ClosePicker { id } => assert_eq!(id, stale_handle.get()),
            _ => panic!("expected stale references picker to close"),
        }
        let handle = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenCallbackPicker { handle, .. } => handle,
            _ => panic!("expected replacement references loading picker"),
        };
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::References { request_id, .. } => request_id,
            _ => panic!("unexpected plugin request"),
        };

        let payload = serde_json::json!({
            "ok": true,
            "file": "src/main.rs",
            "position": { "line": 4, "character": 3 },
            "total": 3,
            "references": [
                {
                    "file": "src/main.rs",
                    "range": {
                        "start": { "line": 4, "character": 3 },
                        "end": { "line": 4, "character": 7 }
                    }
                },
                {
                    "file": "src/lib.rs",
                    "range": {
                        "start": { "line": 8, "character": 2 },
                        "end": { "line": 8, "character": 6 }
                    }
                },
                {
                    "file": "tests/example.rs",
                    "range": {
                        "start": { "line": 12, "character": 1 },
                        "end": { "line": 12, "character": 5 }
                    }
                }
            ]
        });
        runtime
            .resolve_request(stale_request_id, payload.clone())
            .await
            .unwrap();
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
        runtime.resolve_request(request_id, payload).await.unwrap();

        let item = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerItems { id, items } => {
                assert_eq!(id, handle.get());
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].label, "lib.rs:9:3");
                assert_eq!(items[0].annotation.as_deref(), Some("src"));
                assert_eq!(
                    items[0]
                        .data
                        .get("search_path")
                        .and_then(serde_json::Value::as_str),
                    Some("src/lib.rs:9:3")
                );
                items[0].clone()
            }
            _ => panic!("expected reference picker items"),
        };
        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::UpdatePickerStatus { id, status } => {
                assert_eq!(id, handle.get());
                assert_eq!(status.as_deref(), Some("2 references"));
            }
            _ => panic!("expected reference count"),
        }
        assert!(matches!(
            ACTION_DISPATCHER.recv_request(),
            PluginRequest::UpdatePickerBusy { id, busy: false } if id == handle.get()
        ));
        runtime
            .notify_picker(handle, PickerCallback::Selected(item))
            .unwrap();

        match ACTION_DISPATCHER.recv_request() {
            PluginRequest::OpenLocation { location, target } => {
                assert_eq!(location.path, "src/lib.rs");
                assert_eq!(location.line, 8);
                assert_eq!(location.column, 2);
                assert_eq!(
                    location.column_encoding,
                    crate::plugin::LocationColumnEncoding::Utf16
                );
                assert_eq!(target, crate::plugin::OpenLocationTarget::Current);
            }
            _ => panic!("unexpected plugin request"),
        }
        assert!(runtime.picker_plugin(handle).is_none());
    }
}
