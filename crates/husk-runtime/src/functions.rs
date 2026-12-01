//! Generation-bound host references to script functions. Retaining a closure
//! roots its heap cells through the last host reference, including across calls.
use super::*;
use std::sync::Weak;

#[derive(Debug)]
pub(super) struct Lease {
    module: String,
    pub(super) program: String,
    name: String,
    handle: FunctionHandle,
    parameters: Vec<Option<husk_ast::TypeExpr>>,
}

#[derive(Debug, Clone)]
enum Target {
    Named(Callback, Arc<[Option<husk_ast::TypeExpr>]>, Arc<str>),
    Closure(Arc<Lease>),
}

/// A callable owned by one program generation. Cloning shares its lifetime.
/// Drop the last reference when an event handler or other registration ends.
#[derive(Debug, Clone)]
pub struct FunctionRef(Target);

impl PartialEq for FunctionRef {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Target::Named(a, ..), Target::Named(b, ..)) => a == b,
            (Target::Closure(a), Target::Closure(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Eq for FunctionRef {}

impl FunctionRef {
    #[must_use]
    pub fn plugin(&self) -> &str {
        match &self.0 {
            Target::Named(callback, ..) => &callback.plugin,
            Target::Closure(lease) => &lease.program,
        }
    }

    #[must_use]
    pub fn function(&self) -> &str {
        match &self.0 {
            Target::Named(callback, ..) => &callback.function,
            Target::Closure(lease) => &lease.name,
        }
    }

    /// Declaring module that resolves type names in this function’s signature.
    pub fn module(&self) -> &str {
        match &self.0 {
            Target::Named(_, _, module) => module,
            Target::Closure(lease) => &lease.module,
        }
    }

    /// Parameter annotations in declaration order, including unannotated closure parameters.
    pub fn parameters(&self) -> &[Option<husk_ast::TypeExpr>] {
        match &self.0 {
            Target::Closure(lease) => &lease.parameters,
            Target::Named(_, parameters, _) => parameters,
        }
    }
}

impl AnnotatedFunction {
    #[must_use]
    pub fn function_ref(&self) -> FunctionRef {
        FunctionRef(Target::Named(
            self.callback.clone(),
            Arc::clone(&self.parameter_types),
            Arc::clone(&self.module),
        ))
    }
}

/// Script data kept by an in-process host between calls. Dropping the value
/// releases its references to any nested closures.
#[derive(Clone, Debug)]
pub struct RetainedValue {
    value: Value,
    roots: Vec<FunctionRef>,
}

impl std::ops::Deref for RetainedValue {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.value
    }
}

impl Value {
    /// A function is tied to its instance and cannot be imported by a replacement.
    pub fn contains_function(&self) -> bool {
        let mut trace = HeapTrace::default();
        trace.value(self);
        trace.has_named || !trace.functions.is_empty()
    }
}

/// Grants a native module access to callable arguments during the current call.
/// Only the originating instance can invoke the resulting references.
pub struct FunctionRetainer<'vm> {
    vm: &'vm mut Vm,
    program: &'vm str,
}

impl<'vm> FunctionRetainer<'vm> {
    pub(super) fn new(vm: &'vm mut Vm, program: &'vm str) -> Self {
        Self { vm, program }
    }
    pub fn program(&self) -> &'vm str {
        self.program
    }

    pub fn retain_value(&mut self, value: Value) -> anyhow::Result<RetainedValue> {
        let mut trace = HeapTrace::default();
        trace.value(&value);
        let roots = self.retain_closures(trace)?;
        Ok(RetainedValue { value, roots })
    }

    fn retain_closures(&mut self, trace: HeapTrace) -> anyhow::Result<Vec<FunctionRef>> {
        let mut seen = HashSet::new();
        trace
            .functions
            .into_iter()
            .filter(|f| seen.insert(*f))
            .map(|f| self.retain(&Value::Closure(f)))
            .collect()
    }

    /// Rebuild a registration’s closure roots when patching a retained record.
    pub fn patch_record(
        &mut self,
        record: &mut RetainedValue,
        updates: &BTreeMap<String, Value>,
    ) -> anyhow::Result<()> {
        let mutate = |state: &mut Value| {
            let Value::Struct { fields, .. } = state else {
                anyhow::bail!("expected a record")
            };
            Arc::make_mut(fields).extend(updates.iter().map(|(k, v)| (k.clone(), v.clone())));
            Ok(())
        };
        if record.roots.is_empty() {
            let mut trace = HeapTrace::default();
            for update in updates.values() {
                trace.value(update);
            }
            let retained = self.retain_closures(trace)?;
            mutate(&mut record.value)?;
            record.roots = retained;
            Ok(())
        } else {
            let mut candidate = record.value.clone();
            mutate(&mut candidate)?;
            *record = self.retain_value(candidate)?;
            Ok(())
        }
    }

    /// Retain a named function or a heap closure passed by the current script.
    pub fn retain(&mut self, value: &Value) -> anyhow::Result<FunctionRef> {
        match value {
            Value::Callback(callback) => {
                let current = self.vm.named_function(self.program, callback.function());
                anyhow::ensure!(
                    current.as_ref() == Some(callback),
                    "stale Husk callback: {}",
                    callback.function()
                );
                Ok(self
                    .vm
                    .function_ref(self.program, callback.function())
                    .expect("validated callback"))
            }
            Value::Closure(handle) => {
                let closure = self.vm.heap.closure(*handle, self.vm.instance_generation)?;
                anyhow::ensure!(
                    closure.plugin == self.program,
                    "callback belongs to another plugin"
                );
                if let Some(lease) = self.vm.leases.get(handle).and_then(Weak::upgrade) {
                    return Ok(FunctionRef(Target::Closure(lease)));
                }
                let lease = Arc::new(Lease {
                    module: closure.scope.module.name(),
                    program: closure.plugin.clone(),
                    name: closure.scope.module.qualify("<closure>"),
                    handle: *handle,
                    parameters: closure
                        .parameters
                        .iter()
                        .map(|param| param.ty.as_deref().and_then(parameter_type))
                        .collect(),
                });
                self.vm.check_root_limit(*handle)?;
                self.vm.leases.insert(*handle, Arc::downgrade(&lease));
                Ok(FunctionRef(Target::Closure(lease)))
            }
            _ => anyhow::bail!("expected a function, got {}", value.kind_name()),
        }
    }
}

fn parameter_type(text: &str) -> Option<husk_ast::TypeExpr> {
    let file = husk_parser::parse_str(&format!("fn closure_arg(value:{text}) {{}}")).file?;
    if let husk_ast::ItemKind::Fn { params, .. } = &file.items.first()?.kind {
        Some(params.first()?.ty.clone())
    } else {
        None
    }
}

impl Vm {
    pub(super) fn named_function(&self, program: &str, name: &str) -> Option<Callback> {
        let function_id = self.programs.get(program)?.functions.id(name)?;
        self.resolved_callback(program, function_id).ok()
    }

    pub(super) fn function_ref(&self, program: &str, name: &str) -> Option<FunctionRef> {
        let callback = self.named_function(program, name)?;
        let function = self
            .programs
            .get(program)?
            .functions
            .get(callback.function_id?)?;
        Some(FunctionRef(Target::Named(
            callback,
            Arc::clone(&function.parameter_types),
            function.scope.module.name().into(),
        )))
    }

    pub(super) fn check_root_limit(&mut self, handle: FunctionHandle) -> anyhow::Result<()> {
        if self.rooted_functions.len() + self.leases.len() < self.max_function_roots
            || self.rooted_functions.contains(&handle)
        {
            return Ok(());
        }
        self.leases.retain(|_, lease| lease.strong_count() > 0);
        let leased = self
            .leases
            .keys()
            .filter(|key| !self.rooted_functions.contains(key))
            .count();
        anyhow::ensure!(
            self.leases.contains_key(&handle)
                || self.rooted_functions.len() + leased < self.max_function_roots,
            "Husk function root limit exceeded (maximum {})",
            self.max_function_roots
        );
        Ok(())
    }

    pub(super) fn invoke_ref(
        &mut self,
        function: &FunctionRef,
        args: Vec<Value>,
        host: &mut impl Host,
    ) -> anyhow::Result<Value> {
        match &function.0 {
            Target::Named(callback, ..) => self.call_callback(callback, args, host),
            Target::Closure(lease) => {
                anyhow::ensure!(
                    self.leases
                        .get(&lease.handle)
                        .is_some_and(|current| current.ptr_eq(&Arc::downgrade(lease))),
                    "stale Husk callback for another instance"
                );
                self.collect_heap_before_call(&args);
                let mut frame = self.root_frame(lease.program.clone());
                self.call_closure_in_frame(lease.handle, args, &mut frame, host)
            }
        }
    }
}
