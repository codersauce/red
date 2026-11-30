//! Compilation of single scripts and resolved packages into immutable VM programs.
use husk_ast::{Ident, ImplItemKind, Param};
use husk_hir::lower_function_with_reservations;
use husk_semantic::SemanticOptions;
use std::borrow::Cow;

use super::*;

impl CompiledProgram {
    /// Compile a Husk source file using explicit options.
    ///
    /// # Errors
    ///
    /// Returns one ordered, source-aware parser or semantic report.
    pub fn compile(
        name: impl Into<String>,
        source: &str,
        options: &CompileOptions,
    ) -> anyhow::Result<Self> {
        let name = name.into();
        Self::compile_at(name.clone(), format!("plugins/{name}.hk"), source, options)
    }

    /// Compile a Husk source file with a specific diagnostic display path.
    ///
    /// # Errors
    ///
    /// Returns one ordered, source-aware parser or semantic report.
    pub fn compile_at(
        name: impl Into<String>,
        path: impl Into<String>,
        source: &str,
        options: &CompileOptions,
    ) -> anyhow::Result<Self> {
        let name = name.into();
        let path = path.into();
        let source_file = SourceFile::new(path, source);
        if source.len() > options.limits.max_source_bytes {
            return Err(anyhow::Error::new(Report::new(
                Diagnostic::new(
                    "HUSK-C0001",
                    format!(
                        "Husk source is {} bytes; the compile limit is {} bytes",
                        source.len(),
                        options.limits.max_source_bytes
                    ),
                    source_file,
                    Span {
                        range: 0..source.len().min(1),
                        file: None,
                    },
                    "source exceeds the configured compile limit",
                )
                .with_note(format!("while compiling `{name}`")),
            )));
        }

        let parsed = husk_parser::parse_str(source);
        if !parsed.errors.is_empty() {
            let mut errors = parsed.errors;
            errors.sort_by_key(|error| (error.span.range.start, error.span.range.end));
            let diagnostics = errors
                .into_iter()
                .map(|error| {
                    Diagnostic::new(
                        "HUSK-P0001",
                        error.message,
                        source_file.clone(),
                        error.span,
                        "here",
                    )
                    .with_note(format!("while parsing plugin `{name}`"))
                })
                .collect::<Vec<_>>();
            return Err(anyhow::Error::new(Report::from_diagnostics(diagnostics)));
        }

        let file = parsed
            .file
            .ok_or_else(|| anyhow::anyhow!("parser did not return a file for `{name}`"))?;
        if file.items.len() > options.limits.max_top_level_items {
            let span = file.items.get(options.limits.max_top_level_items).map_or(
                Span {
                    range: 0..source.len().min(1),
                    file: None,
                },
                |item| item.span.clone(),
            );
            return Err(anyhow::Error::new(Report::new(
                Diagnostic::new(
                    "HUSK-C0002",
                    format!(
                        "Husk source has {} top-level items; the compile limit is {}",
                        file.items.len(),
                        options.limits.max_top_level_items
                    ),
                    source_file,
                    span,
                    "top-level item limit exceeded here",
                )
                .with_note(format!("while compiling `{name}`")),
            )));
        }

        let mut compiler = Compiler::new(name, options, Vec::new())?;
        compiler.add(source_file, Cow::Owned(file), None, None)?;
        compiler.finish()
    }

    /// Compile every source module in a deterministically resolved package.
    ///
    /// External native/Wasm modules come from `options.modules`; source-module
    /// descriptors are derived from public declarations and are used only for
    /// cross-file checking and local dispatch.
    pub fn compile_package(
        package: &ResolvedPackage,
        options: &CompileOptions,
    ) -> anyhow::Result<Self> {
        let selection = package.select_sources(
            options
                .semantic_profile
                .executable_flags(&options.cfg_flags),
        );
        let source_modules = selection.descriptors(&package.manifest)?;
        let external_names = options
            .modules
            .iter()
            .map(|module| module.name.as_str())
            .collect::<HashSet<_>>();
        for module in &source_modules {
            if external_names.contains(module.name.as_str()) {
                anyhow::bail!(
                    "source module `{}` conflicts with a registered external module",
                    module.name
                );
            }
        }

        let mut compiler = Compiler::new(
            package.manifest.package.name.clone(),
            options,
            source_modules,
        )?;
        for module in &package.modules {
            if module.source.len() > options.limits.max_source_bytes {
                anyhow::bail!(
                    "Husk module `{}` is {} bytes; the compile limit is {} bytes",
                    module.display_path.display(),
                    module.source.len(),
                    options.limits.max_source_bytes
                );
            }
            if module.syntax.items.len() > options.limits.max_top_level_items {
                anyhow::bail!(
                    "Husk module `{}` has {} top-level items; the compile limit is {}",
                    module.display_path.display(),
                    module.syntax.items.len(),
                    options.limits.max_top_level_items
                );
            }
            let Some(selected) = selection.get(&module.module_path) else {
                continue;
            };
            let source = SourceFile::new(
                module.display_path.to_string_lossy().into_owned(),
                Arc::clone(&module.source),
            );
            compiler.add(
                source,
                Cow::Borrowed(&module.syntax),
                Some(selected),
                Some(module),
            )?;
        }
        compiler.finish()
    }
}

struct RootModule {
    source: SourceFile,
    syntax: Arc<File>,
    semantic: Option<Arc<SemanticResult>>,
}

/// Builds one program from either a single script or an ordered module graph.
struct Compiler<'a> {
    name: String,
    options: &'a CompileOptions,
    declarations: Cow<'a, [File]>,
    registered_roots: HashSet<String>,
    source_modules: Vec<ModuleDescriptor>,
    sources: Vec<SourceFile>,
    diagnostics: Vec<Diagnostic>,
    functions: HashMap<String, Function>,
    semantics: BTreeMap<String, Arc<SemanticResult>>,
    root: Option<RootModule>,
}

impl<'a> Compiler<'a> {
    fn new(
        name: String,
        options: &'a CompileOptions,
        source_modules: Vec<ModuleDescriptor>,
    ) -> anyhow::Result<Self> {
        let mut declarations = Cow::Borrowed(options.declarations.as_slice());
        for module in options.modules.iter().chain(&source_modules) {
            module.validate()?;
            declarations.to_mut().push(module_declaration_ast(module)?);
        }
        Ok(Self {
            name,
            options,
            source_modules,
            registered_roots: declarations
                .iter()
                .flat_map(extern_roots)
                .map(str::to_owned)
                .collect(),
            declarations,
            sources: Vec::new(),
            diagnostics: Vec::new(),
            functions: HashMap::new(),
            semantics: BTreeMap::new(),
            root: None,
        })
    }

    fn add(
        &mut self,
        source: SourceFile,
        syntax: Cow<'_, File>,
        selected: Option<&File>,
        module: Option<&SourceModule>,
    ) -> anyhow::Result<()> {
        let file = match selected {
            Some(file) => Cow::Borrowed(file),
            None => syntax.configured(
                self.options
                    .semantic_profile
                    .executable_flags(&self.options.cfg_flags),
            ),
        };
        let path = module.map_or(&[][..], |m| m.module_path.as_slice());
        let module_name = module.map(SourceModule::qualified_name);
        let (semantic, context) = self.check(&source, &file, path, module_name.as_deref());
        if module.is_none() {
            // A script reports semantic errors before lowering. Packages
            // gather diagnostics in module order before reporting.
            self.finish_diagnostics()?;
        }
        let scope = Arc::new(ModuleScope {
            host_payloads: context
                .as_ref()
                .map(husk_semantic::MethodContext::host_payload_types)
                .unwrap_or_default(),
            profile: self.options.semantic_profile,
            path: path.to_vec(),
            imports: collect_function_imports(&file, path, &self.registered_roots),
        });
        let empty = SemanticResult::default();
        insert_file_functions(
            &mut self.functions,
            &file,
            scope,
            semantic.as_deref().unwrap_or(&empty),
            context,
            module.is_some(),
        )?;
        let semantic = semantic.filter(|_| self.options.typecheck);
        self.sources.push(source.clone());
        if let (Some(name), Some(checked)) = (module_name, semantic.as_ref()) {
            self.semantics.insert(name, Arc::clone(checked));
        }
        if path.is_empty() {
            self.root = Some(RootModule {
                source,
                syntax: Arc::new(syntax.into_owned()),
                semantic,
            });
        }
        Ok(())
    }

    fn check(
        &mut self,
        source: &SourceFile,
        file: &File,
        path: &[String],
        module: Option<&str>,
    ) -> (
        Option<Arc<SemanticResult>>,
        Option<husk_semantic::MethodContext>,
    ) {
        let options = self.options;
        if !options.typecheck && options.semantic_profile == SemanticProfile::LegacyJavaScript {
            return (None, None);
        }
        let (result, context) = husk_semantic::analyze_for_compilation(
            file,
            &self.declarations,
            SemanticOptions {
                prelude: options.prelude,
                cfg_flags: options.cfg_flags.clone(),
                profile: options.semantic_profile,
                module_path: path.to_vec(),
            },
        );
        // Native lowering needs resolved variant constructors and receiver types
        // even when the caller opts out of rejecting semantic diagnostics.
        if !options.typecheck {
            return (Some(Arc::new(result)), Some(context));
        }
        let mut errors = result
            .symbols
            .errors
            .iter()
            .chain(&result.type_errors)
            .collect::<Vec<_>>();
        errors.sort_by_key(|e| (e.span.range.start, e.span.range.end, e.message.as_str()));
        let (kind, name) = module.map_or(("plugin", self.name.as_str()), |name| ("module", name));
        self.diagnostics.extend(errors.into_iter().map(|error| {
            Diagnostic::new(
                "HUSK-T0001",
                error.message.clone(),
                source.clone(),
                error.span.clone(),
                "incompatible Husk expression",
            )
            .with_note(format!("while typechecking {kind} `{name}`"))
        }));
        (
            Some(Arc::new(result)),
            (options.semantic_profile == SemanticProfile::Native).then_some(context),
        )
    }

    fn finish_diagnostics(&mut self) -> anyhow::Result<()> {
        if !self.diagnostics.is_empty() {
            return Err(anyhow::Error::new(Report::from_diagnostics(
                std::mem::take(&mut self.diagnostics),
            )));
        }
        Ok(())
    }

    fn finish(mut self) -> anyhow::Result<CompiledProgram> {
        self.finish_diagnostics()?;
        let options = self.options;
        let tables =
            finalize_function_table(self.functions, &options.modules, &self.registered_roots)?;
        let root = self
            .root
            .ok_or_else(|| anyhow::anyhow!("package has no entry module"))?;
        Ok(CompiledProgram {
            name: self.name.into(),
            functions: Arc::new(tables.functions),
            module_functions: tables.module_functions.into(),
            source: root.source,
            source_map: SourceMap::new(self.sources),
            syntax: root.syntax,
            semantic: root.semantic,
            module_semantics: Arc::new(self.semantics),
            semantic_profile: options.semantic_profile,
            modules: options.modules.clone().into(),
            source_modules: self.source_modules.into(),
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct FunctionScope {
    pub(super) module: Arc<ModuleScope>,
    pub(super) reservations: HashSet<LocalId>,
}

impl FunctionScope {
    pub(super) fn root() -> Arc<Self> {
        static ROOT: std::sync::LazyLock<Arc<FunctionScope>> =
            std::sync::LazyLock::new(Arc::default);
        Arc::clone(&ROOT)
    }
}

#[derive(Debug, Default)]
pub(super) struct ModuleScope {
    pub(super) host_payloads: Vec<String>,
    profile: SemanticProfile,
    path: Vec<String>,
    imports: HashMap<String, String>,
}

impl ModuleScope {
    pub(super) fn name(&self) -> String {
        self.path.join("::")
    }

    pub(super) fn legacy(&self) -> bool {
        self.profile == SemanticProfile::LegacyJavaScript
    }

    pub(super) fn arithmetic(&self, ty: Option<&str>) -> stdlib::Arithmetic {
        stdlib::Arithmetic::new(self.profile, ty)
    }

    // The VM charges closure metadata using its logical size even when shared.
    pub(super) fn size_bytes(&self) -> usize {
        self.path
            .iter()
            .chain(self.host_payloads.iter())
            .map(String::len)
            .sum::<usize>()
            .saturating_add(
                self.imports
                    .iter()
                    .map(|(name, path)| name.len().saturating_add(path.len()))
                    .sum::<usize>(),
            )
    }

    pub(super) fn qualify(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.path.join("::"))
        }
    }

    pub(super) fn is_import(&self, name: &str) -> bool {
        self.imports.contains_key(name)
    }

    pub(super) fn resolve(&self, spelling: &str) -> String {
        self.imports.get(spelling).cloned().unwrap_or_else(|| {
            let segments =
                husk_ast::resolve_module_path(spelling.split("::"), &self.path, |_| false);
            if segments.is_empty() {
                spelling.to_owned()
            } else {
                segments.join("::")
            }
        })
    }

    pub(super) fn relative(&self, name: &str) -> Option<String> {
        if self.path.is_empty()
            || matches!(name.split_once("::"), Some(("crate" | "self" | "super", _)))
        {
            return None;
        }
        Some(self.qualify(name))
    }

    pub(super) fn function<'f>(
        &self,
        name: &str,
        resolved: &str,
        functions: &'f HashMap<String, FunctionId>,
    ) -> Option<(&'f String, &'f FunctionId)> {
        functions
            .get_key_value(resolved)
            .or_else(|| functions.get_key_value(&self.relative(name)?))
    }
}

fn test_descriptor(item: &husk_ast::Item, qualified_name: &str) -> Option<TestDescriptor> {
    item.is_test().then(|| TestDescriptor {
        qualified_name: qualified_name.to_string(),
        ignored: item.is_ignored(),
        expectation: if item.should_panic() {
            TestExpectation::Panic {
                expected: item.expected_panic_message().map(str::to_string),
            }
        } else {
            TestExpectation::Pass
        },
    })
}

fn insert_file_functions(
    functions: &mut HashMap<String, Function>,
    file: &File,
    scope: Arc<ModuleScope>,
    checked: &SemanticResult,
    mut context: Option<husk_semantic::MethodContext>,
    package: bool,
) -> anyhow::Result<()> {
    let lower =
        |name: &str, params: &[Param], body: &[husk_ast::Stmt], checked: &SemanticResult| {
            let (hir, reservations) = lower_function_with_reservations(
                params,
                body,
                &checked.name_resolution,
                &checked.type_resolution,
                &checked.variant_calls,
                &checked.variant_patterns,
            );
            Function {
                parameter_types: params.iter().map(|p| Some(p.ty.clone())).collect(),
                qualified_name: scope.qualify(name),
                hir,
                scope: Arc::new(FunctionScope {
                    module: Arc::clone(&scope),
                    reservations,
                }),
                test: None,
                receiver: None,
                attributes: Vec::new(),
                return_type: None,
                declaration_order: usize::MAX,
            }
        };
    for item in &file.items {
        let ItemKind::Fn {
            name,
            params,
            body,
            ret_type,
            ..
        } = &item.kind
        else {
            continue;
        };
        let mut function = lower(&name.name, params, body, checked);
        function.test = test_descriptor(item, &function.qualified_name);
        function.attributes = item.attributes.clone();
        function.return_type = ret_type.clone();
        function.declaration_order = functions.len();
        // Historical unchecked scripts accept the last definition.
        let previous = functions.insert(function.qualified_name.clone(), function);
        if package && let Some(previous) = previous {
            anyhow::bail!("duplicate package function `{}`", previous.qualified_name);
        }
    }

    let traits = file
        .items
        .iter()
        .filter_map(|item| {
            let ItemKind::Trait(definition) = &item.kind else {
                return None;
            };
            Some((definition.name.name.as_str(), definition))
        })
        .collect::<HashMap<_, _>>();

    for item in &file.items {
        let ItemKind::Impl(impl_block) = &item.kind else {
            continue;
        };
        let type_name = runtime_type_name(&impl_block.self_ty)?;
        let mut insert_method = |name: &Ident,
                                 receiver: Option<SelfReceiver>,
                                 params: &[Param],
                                 body: &[husk_ast::Stmt],
                                 default: Option<&husk_ast::TraitMethod>|
         -> anyhow::Result<()> {
            let params = impl_block.method_parameters(name, receiver, params);
            let specialized = default
                .zip(context.as_mut())
                .and_then(|(method, ctx)| ctx.analyze_inherited(impl_block, method, &params));
            // Older frontends allow generic defaults with incomplete type information.
            // Use a complete specialization when available and retain their lowering otherwise.
            let resolution = specialized.as_ref().unwrap_or(checked);
            let mut function = lower(
                &format!("{type_name}::{}", name.name),
                &params,
                body,
                resolution,
            );
            function.receiver = receiver;
            if let Some(previous) = functions.insert(function.qualified_name.clone(), function) {
                anyhow::bail!(
                    "duplicate package function or method `{}`",
                    previous.qualified_name
                );
            }
            Ok(())
        };
        let mut implemented_methods = HashSet::new();
        for impl_item in &impl_block.items {
            let ImplItemKind::Method(method) = &impl_item.kind else {
                continue;
            };
            implemented_methods.insert(method.name.name.as_str());
            if method.is_extern {
                continue;
            }
            insert_method(
                &method.name,
                method.receiver,
                &method.params,
                &method.body,
                None,
            )?;
        }

        let Some(trait_ref) = &impl_block.trait_ref else {
            continue;
        };
        let trait_name = runtime_type_name(trait_ref)?;
        let Some(trait_definition) = traits.get(trait_name.as_str()) else {
            continue;
        };
        for trait_item in &trait_definition.items {
            let husk_ast::TraitItemKind::Method(method) = &trait_item.kind;
            let Some(default_body) = &method.default_body else {
                continue;
            };
            if implemented_methods.contains(method.name.name.as_str()) {
                continue;
            }
            insert_method(
                &method.name,
                method.receiver,
                &method.params,
                default_body,
                Some(method),
            )?;
        }
    }
    Ok(())
}

fn runtime_type_name(ty: &TypeExpr) -> anyhow::Result<String> {
    match &ty.kind {
        TypeExprKind::Named(name) | TypeExprKind::Generic { name, .. } => Ok(name.name.clone()),
        TypeExprKind::Array(_) => Ok("Array".to_string()),
        TypeExprKind::Tuple(_) => Ok("Tuple".to_string()),
        TypeExprKind::Function { .. } | TypeExprKind::ImplTrait { .. } => {
            anyhow::bail!("methods cannot be implemented for this runtime type")
        }
    }
}

fn extern_roots(file: &File) -> impl Iterator<Item = &str> {
    file.items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::ExternBlock { items, .. } => Some(items),
            _ => None,
        })
        .flatten()
        .filter_map(|item| match &item.kind {
            husk_ast::ExternItemKind::Mod { binding, .. } => Some(binding.name.as_str()),
            _ => None,
        })
}

fn collect_function_imports(
    file: &File,
    module_path: &[String],
    registered: &HashSet<String>,
) -> HashMap<String, String> {
    // Preserve unanchored host imports in unchecked scripts. Only qualify
    // declared local children when no registered root owns the spelling.
    let mut children = file
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Mod { name } if !registered.contains(&name.name) => Some(name.name.as_str()),
            _ => None,
        })
        .collect::<HashSet<_>>();
    for name in extern_roots(file) {
        children.remove(name);
    }
    let mut imports = HashMap::new();
    for item in &file.items {
        let ItemKind::Use { path, kind } = &item.kind else {
            continue;
        };
        for (prefix, alias) in kind.items(path) {
            let path = husk_ast::resolve_module_path(
                prefix
                    .iter()
                    .chain(std::iter::once(alias))
                    .map(|i| i.name.as_str()),
                module_path,
                |name| children.contains(name),
            );
            if !path.is_empty() {
                imports.insert(alias.name.clone(), path.join("::"));
            }
        }
    }
    imports
}

fn stable_callable_id(namespace: &str, name: &str) -> u64 {
    // FNV-1a is deliberately simple and platform-independent. Compilation
    // rejects the exceedingly unlikely collision instead of silently routing
    // one callable to another.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in namespace
        .bytes()
        .chain(std::iter::once(0))
        .chain(name.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

struct FinalizedCallTables {
    functions: FunctionTable,
    module_functions: HashMap<ModuleFunctionId, ModuleFunctionTarget>,
}

fn finalize_function_table(
    functions: HashMap<String, Function>,
    modules: &[ModuleDescriptor],
    registered_roots: &HashSet<String>,
) -> anyhow::Result<FinalizedCallTables> {
    let mut entries = functions.into_iter().collect::<Vec<_>>();
    entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let mut by_name = HashMap::with_capacity(entries.len());
    let mut by_id = HashMap::with_capacity(entries.len());
    for (index, (name, _)) in entries.iter().enumerate() {
        let id = FunctionId::from_raw(stable_callable_id("script", name));
        if let Some(previous) = by_id.insert(id, index) {
            anyhow::bail!(
                "stable Husk function ID collision between `{}` and `{name}`",
                entries[previous].0
            );
        }
        by_name.insert(name.clone(), id);
    }

    let mut module_paths = Vec::new();
    for module in modules {
        for function in &module.functions {
            let path = format!("{}::{}", module.name, function.name);
            module_paths.push((path.clone(), path));
        }
        for interface in &module.interfaces {
            for function in &interface.functions {
                let target = format!("{}::{}::{}", module.name, interface.name, function.name);
                let path = if interface.name == module.name.as_str() {
                    format!("{}::{}", module.name, function.name)
                } else {
                    target.clone()
                };
                module_paths.push((path, target));
            }
        }
    }
    module_paths.sort_unstable();
    for paths in module_paths.windows(2) {
        anyhow::ensure!(
            paths[0].0 != paths[1].0,
            "duplicate Husk module-function path `{}` targets both `{}` and `{}`",
            paths[0].0,
            paths[0].1,
            paths[1].1
        );
    }
    let mut module_functions = HashMap::with_capacity(module_paths.len());
    let mut module_ids = HashMap::with_capacity(module_paths.len());
    for (path, target) in module_paths {
        let id = ModuleFunctionId::from_raw(stable_callable_id("module", &path));
        if let Some(previous) = module_functions.insert(id, ModuleFunctionTarget { path: target }) {
            anyhow::bail!(
                "stable Husk module-function ID collision between `{}` and `{path}`",
                previous.path
            );
        }
        module_ids.insert(path, id);
    }

    for (_, function) in &mut entries {
        Resolver {
            registered_roots,
            scope: &function.scope.module,
            functions: &by_name,
            modules: &module_ids,
        }
        .statements(&mut function.hir.body)?;
    }

    Ok(FinalizedCallTables {
        functions: FunctionTable {
            entries: entries
                .into_iter()
                .map(|(_, function)| Arc::new(function))
                .collect(),
            by_name,
            by_id,
        },
        module_functions,
    })
}

struct Resolver<'a> {
    registered_roots: &'a HashSet<String>,
    scope: &'a ModuleScope,
    functions: &'a HashMap<String, FunctionId>,
    modules: &'a HashMap<String, ModuleFunctionId>,
}

impl Resolver<'_> {
    fn function_id(&self, name: &str) -> Option<FunctionId> {
        self.resolved_function(name, &self.scope.resolve(name))
    }

    fn resolved_function(&self, name: &str, resolved: &str) -> Option<FunctionId> {
        if self.scope.legacy() {
            return self
                .scope
                .function(name, resolved, self.functions)
                .map(|(_, id)| *id);
        }
        let explicit = self.scope.is_import(name)
            || name
                .split_once("::")
                .is_some_and(|(head, _)| self.registered_roots.contains(head));
        if !explicit && let Some(id) = self.relative_function(name) {
            return Some(id);
        }
        if self.modules.contains_key(resolved) {
            return self.functions.get(resolved).copied();
        }
        self.scope
            .function(name, resolved, self.functions)
            .map(|(_, id)| *id)
    }

    fn relative_function(&self, name: &str) -> Option<FunctionId> {
        self.functions.get(&self.scope.relative(name)?).copied()
    }

    fn statements(&self, statements: &mut [Stmt]) -> anyhow::Result<()> {
        for statement in statements {
            self.statement(statement)?;
        }
        Ok(())
    }

    fn statement(&self, statement: &mut Stmt) -> anyhow::Result<()> {
        match &mut statement.kind {
            StmtKind::Let {
                value, else_block, ..
            } => {
                if let Some(value) = value {
                    self.expr(value)?;
                }
                if let Some(block) = else_block {
                    self.statements(&mut block.statements)?;
                }
            }
            StmtKind::Assign { target, value, .. } => {
                self.expr(target)?;
                self.expr(value)?;
            }
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => self.expr(expr)?,
            StmtKind::Return { value } => {
                if let Some(value) = value {
                    self.expr(value)?;
                }
            }
            StmtKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond)?;
                self.statements(&mut then_branch.statements)?;
                if let Some(branch) = else_branch {
                    self.statement(branch)?;
                }
            }
            StmtKind::While { cond, body } => {
                self.expr(cond)?;
                self.statements(&mut body.statements)?;
            }
            StmtKind::Loop { body } | StmtKind::Block(body) => {
                self.statements(&mut body.statements)?;
            }
            StmtKind::ForIn { iterable, body, .. } => {
                self.expr(iterable)?;
                self.statements(&mut body.statements)?;
            }
            StmtKind::IfLet {
                scrutinee,
                then_branch,
                else_branch,
                ..
            } => {
                self.expr(scrutinee)?;
                self.statements(&mut then_branch.statements)?;
                if let Some(branch) = else_branch {
                    self.statement(branch)?;
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
        }
        Ok(())
    }

    fn expr(&self, expr: &mut Expr) -> anyhow::Result<()> {
        let is_constructor = expr.constructor.is_some();
        match &mut expr.kind {
            ExprKind::Call {
                callee,
                target,
                args,
                ..
            } => {
                self.expr(callee)?;
                for argument in args.iter_mut() {
                    self.expr(argument)?;
                }
                *target = self.call_target(callee, args, is_constructor)?;
            }
            ExprKind::MethodCall {
                receiver,
                method,
                target,
                args,
                ..
            } => {
                self.expr(receiver)?;
                for argument in args {
                    self.expr(argument)?;
                }
                *target = self.method_target(receiver, method)?;
            }
            ExprKind::Field { base, .. }
            | ExprKind::Unary { expr: base, .. }
            | ExprKind::TupleField { base, .. }
            | ExprKind::Try { expr: base }
            | ExprKind::Cast { expr: base, .. } => self.expr(base)?,
            ExprKind::Binary { left, right, .. }
            | ExprKind::Index {
                base: left,
                index: right,
            }
            | ExprKind::Assign {
                target: left,
                value: right,
                ..
            } => {
                self.expr(left)?;
                self.expr(right)?;
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                for nested in [cond, then_branch, else_branch] {
                    self.expr(nested)?;
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee)?;
                for arm in arms {
                    self.expr(&mut arm.expr)?;
                }
            }
            ExprKind::Block(block) => self.statements(&mut block.statements)?,
            ExprKind::Struct { fields, .. } => {
                for field in fields {
                    self.expr(&mut field.value)?;
                }
            }
            ExprKind::FormatPrint { args, .. }
            | ExprKind::Format { args, .. }
            | ExprKind::Array { elements: args }
            | ExprKind::Tuple { elements: args } => {
                for argument in args {
                    self.expr(argument)?;
                }
            }
            ExprKind::Closure { body, .. } => self.expr(body)?,
            ExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start)?;
                }
                if let Some(end) = end {
                    self.expr(end)?;
                }
            }
            ExprKind::Ident {
                name,
                local: None,
                function,
            } => {
                *function = self.function_id(name);
            }
            ExprKind::Path { segments, function } => {
                *function = self.function_id(&segments.join("::"));
            }
            ExprKind::Literal(_)
            | ExprKind::Ident { local: Some(_), .. }
            | ExprKind::JsLiteral { .. } => {}
        }
        Ok(())
    }

    fn call_target(
        &self,
        callee: &Expr,
        args: &[Expr],
        is_constructor: bool,
    ) -> anyhow::Result<CallTarget> {
        if is_constructor {
            return Ok(CallTarget::Constructor);
        }
        let spelling = match &callee.kind {
            ExprKind::Ident { local: Some(_), .. } => return Ok(CallTarget::Indirect),
            ExprKind::Ident {
                name, local: None, ..
            } => name.clone(),
            ExprKind::Path { segments, .. } => {
                let path = segments.join("::");
                if enum_constructor_path(&path).is_some() {
                    return Ok(CallTarget::Constructor);
                }
                path
            }
            _ => return Ok(CallTarget::Indirect),
        };
        let resolved = self.scope.resolve(&spelling);
        if let Some(id) = self.resolved_function(&spelling, &resolved) {
            return Ok(CallTarget::Script(id));
        }
        if let Some(module) = self.modules.get(&resolved).copied() {
            return Ok(CallTarget::Module(module));
        }
        let argument_types = args
            .iter()
            .map(|argument| argument.ty.as_deref())
            .collect::<Vec<_>>();
        match StdIntrinsic::resolve_function(&spelling, &argument_types) {
            FunctionResolution::Unique(intrinsic) => return Ok(CallTarget::Intrinsic(intrinsic)),
            FunctionResolution::Ambiguous if !self.scope.legacy() => {
                anyhow::bail!("native Husk call `{spelling}` has ambiguous intrinsic overloads")
            }
            FunctionResolution::Missing | FunctionResolution::Ambiguous => {}
        }
        if self.scope.legacy() {
            Ok(CallTarget::LegacyDynamic)
        } else {
            anyhow::bail!("native Husk call `{spelling}` has no resolved callable target")
        }
    }

    fn method_target(&self, receiver: &Expr, method: &str) -> anyhow::Result<MethodTarget> {
        if let ExprKind::Ident {
            name, local: None, ..
        } = &receiver.kind
        {
            let module_path = format!("{name}::{method}");
            if let Some(module) = self.modules.get(&module_path).copied() {
                return Ok(MethodTarget::Module(module));
            }
        }

        let receiver_type = receiver.ty.clone().or_else(|| match &receiver.kind {
            ExprKind::Struct { name, .. } | ExprKind::Path { segments: name, .. } => {
                Some(name.join("::"))
            }
            _ => None,
        });
        if let Some(receiver_type) = &receiver_type {
            let method_name = format!("{receiver_type}::{method}");
            if !self.scope.legacy()
                && let Some(function) = self.relative_function(&method_name)
            {
                return Ok(MethodTarget::Script(function));
            }
            if let Some(function) = self.function_id(&method_name) {
                return Ok(MethodTarget::Script(function));
            }
        }
        if self.scope.legacy() {
            return Ok(MethodTarget::LegacyDynamic);
        }

        let receiver_type = receiver_type.as_deref().unwrap_or("<inferred>");
        let intrinsic = StdIntrinsic::resolve_method(receiver_type, method).ok_or_else(|| {
            anyhow::anyhow!(
                "native Husk method `{receiver_type}::{method}` has no intrinsic target"
            )
        })?;
        Ok(MethodTarget::Intrinsic(intrinsic))
    }
}

#[test]
fn same_named_interface_rejects_colliding_root_function() {
    let function = FunctionDescriptor::new("add", Vec::new(), TypeDescriptor::I32).unwrap();
    let interface = InterfaceDescriptor::new("math", vec![function.clone()]).unwrap();
    let module = ModuleDescriptor::new(
        "math",
        Version::new(1, 0, 0),
        vec![function],
        vec![interface],
    )
    .unwrap();

    let error = finalize_function_table(HashMap::new(), &[module], &HashSet::new())
        .err()
        .unwrap();

    assert!(
        error
            .to_string()
            .contains("duplicate Husk module-function path `math::add`"),
        "{error}"
    );
}
