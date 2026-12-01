//! Descriptors and declaration stubs shared by package compilation and tooling.

use std::collections::{BTreeMap, HashMap, HashSet};

use husk_ast::{EnumVariantFields, File, ItemKind, TypeExpr, TypeExprKind, Visibility};
use husk_types::{
    FieldDescriptor, FunctionDescriptor, InterfaceDescriptor, ModuleDescriptor,
    ParameterDescriptor, TypeDefinitionDescriptor, TypeDefinitionKind, TypeDescriptor,
    VariantCaseDescriptor,
};

use crate::{PackageManifest, ResolvedPackage};
use std::borrow::Cow;

#[derive(Default)]
struct SourceModuleDescriptorBuilder {
    functions: Vec<FunctionDescriptor>,
    types: Vec<TypeDefinitionDescriptor>,
    interfaces: BTreeMap<String, SourceInterfaceDescriptorBuilder>,
}

#[derive(Default)]
struct SourceInterfaceDescriptorBuilder {
    functions: Vec<FunctionDescriptor>,
    types: Vec<TypeDefinitionDescriptor>,
}

/// Active source modules and their enabled items for one configuration. The
/// physical graph belongs to the resolver, including conditionally unused files.
pub struct SourceSelection<'a> {
    files: BTreeMap<&'a [String], Cow<'a, File>>,
}

impl ResolvedPackage {
    pub fn select_sources(&self, flags: Option<&HashSet<String>>) -> SourceSelection<'_> {
        SourceSelection::new(
            self.modules
                .iter()
                .map(|m| (m.module_path.as_slice(), &m.syntax)),
            flags,
        )
    }
}

impl<'a> SourceSelection<'a> {
    /// Accept physical modules from the package or their current editor overlays.
    pub fn new(
        files: impl IntoIterator<Item = (&'a [String], &'a File)>,
        flags: Option<&HashSet<String>>,
    ) -> Self {
        let physical: BTreeMap<_, _> = files.into_iter().collect();
        let mut reachable = HashSet::from([Vec::new()]);
        let mut files = BTreeMap::new();
        for (path, file) in physical {
            if flags.is_some() && !reachable.contains(path) {
                continue;
            }
            let file = file.configured(flags);
            for item in &file.items {
                if let ItemKind::Mod { name } = &item.kind {
                    let mut child = path.to_vec();
                    child.push(name.name.clone());
                    reachable.insert(child);
                }
            }
            files.insert(path, file);
        }
        Self { files }
    }

    pub fn get(&self, path: &[String]) -> Option<&File> {
        self.files.get(path).map(Cow::as_ref)
    }

    fn children(&self) -> impl Iterator<Item = (&[String], &File)> {
        self.files
            .iter()
            .filter(|(path, _)| !path.is_empty())
            .map(|(path, file)| (*path, file.as_ref()))
    }
}

/// Derive typed descriptors for every public source module in a resolved package.
///
/// Language tooling uses the same descriptors as runtime compilation so that
/// cross-file analysis cannot drift from executable package semantics.
pub fn source_module_descriptors(
    package: &ResolvedPackage,
) -> anyhow::Result<Vec<ModuleDescriptor>> {
    package.select_sources(None).descriptors(&package.manifest)
}

impl SourceSelection<'_> {
    pub fn descriptors(&self, package: &PackageManifest) -> anyhow::Result<Vec<ModuleDescriptor>> {
        let mut named_types = HashMap::new();
        for (module_path, file) in self.children() {
            for item in &file.items {
                let (name, is_public) = match &item.kind {
                    ItemKind::Struct { name, .. }
                    | ItemKind::Enum { name, .. }
                    | ItemKind::TypeAlias { name, .. } => {
                        (&name.name, item.visibility == Visibility::Public)
                    }
                    _ => continue,
                };
                if is_public {
                    named_types.insert(
                        (module_path.to_vec(), name.clone()),
                        package_type_name(package, module_path, name),
                    );
                }
            }
        }

        let mut builders = BTreeMap::<String, SourceModuleDescriptorBuilder>::new();
        for (module_path, file) in self.children() {
            let root = module_path[0].clone();
            if root == "std" {
                anyhow::bail!("`std` is reserved and cannot be a package source module");
            }
            let interface = (module_path.len() > 1).then(|| module_path[1..].join("_"));
            let builder = builders.entry(root).or_default();

            for item in &file.items {
                if item.visibility != Visibility::Public {
                    continue;
                }
                match &item.kind {
                    ItemKind::Fn {
                        name,
                        type_params,
                        params,
                        ret_type,
                        ..
                    } => {
                        if !type_params.is_empty() {
                            anyhow::bail!(
                                "public package function `{}` cannot be generic yet",
                                name.name
                            );
                        }
                        let parameters = params
                            .iter()
                            .map(|parameter| {
                                ParameterDescriptor::new(
                                    parameter.name.name.clone(),
                                    source_type_descriptor(
                                        &parameter.ty,
                                        module_path,
                                        &named_types,
                                    )?,
                                )
                                .map_err(anyhow::Error::from)
                            })
                            .collect::<anyhow::Result<Vec<_>>>()?;
                        let result = ret_type
                            .as_ref()
                            .map(|ty| source_type_descriptor(ty, module_path, &named_types))
                            .transpose()?
                            .unwrap_or(TypeDescriptor::Unit);
                        let function =
                            FunctionDescriptor::new(name.name.clone(), parameters, result)?;
                        match &interface {
                            Some(interface) => builder
                                .interfaces
                                .entry(interface.clone())
                                .or_default()
                                .functions
                                .push(function),
                            None => builder.functions.push(function),
                        }
                    }
                    ItemKind::Struct { name, fields, .. } => {
                        let definition = TypeDefinitionDescriptor::new(
                            named_types
                                .get(&(module_path.to_vec(), name.name.clone()))
                                .expect("public type name was indexed")
                                .clone(),
                            TypeDefinitionKind::Record(
                                fields
                                    .iter()
                                    .map(|field| {
                                        FieldDescriptor::new(
                                            field.name.name.clone(),
                                            source_type_descriptor(
                                                &field.ty,
                                                module_path,
                                                &named_types,
                                            )?,
                                        )
                                        .map_err(anyhow::Error::from)
                                    })
                                    .collect::<anyhow::Result<Vec<_>>>()?,
                            ),
                        )?;
                        push_source_type(builder, interface.as_deref(), definition);
                    }
                    ItemKind::Enum { name, variants, .. } => {
                        let cases = variants
                        .iter()
                        .map(|variant| {
                            let payload = match &variant.fields {
                                EnumVariantFields::Unit => None,
                                EnumVariantFields::Tuple(types) if types.len() == 1 => Some(
                                    source_type_descriptor(
                                        &types[0],
                                        module_path,
                                        &named_types,
                                    )?,
                                ),
                                EnumVariantFields::Tuple(types) => Some(TypeDescriptor::Tuple(
                                    types
                                        .iter()
                                        .map(|ty| {
                                            source_type_descriptor(
                                                ty,
                                                module_path,
                                                &named_types,
                                            )
                                        })
                                        .collect::<anyhow::Result<Vec<_>>>()?,
                                )),
                                EnumVariantFields::Struct(_) => {
                                    anyhow::bail!(
                                        "public struct-like enum variant `{}::{}` is not yet supported across modules",
                                        name.name,
                                        variant.name.name
                                    )
                                }
                            };
                            VariantCaseDescriptor::new(variant.name.name.clone(), payload)
                                .map_err(anyhow::Error::from)
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?;
                        let definition = TypeDefinitionDescriptor::new(
                            named_types
                                .get(&(module_path.to_vec(), name.name.clone()))
                                .expect("public type name was indexed")
                                .clone(),
                            TypeDefinitionKind::Variant(cases),
                        )?;
                        push_source_type(builder, interface.as_deref(), definition);
                    }
                    ItemKind::TypeAlias { name, ty } => {
                        let definition = TypeDefinitionDescriptor::new(
                            named_types
                                .get(&(module_path.to_vec(), name.name.clone()))
                                .expect("public type name was indexed")
                                .clone(),
                            TypeDefinitionKind::Alias(source_type_descriptor(
                                ty,
                                module_path,
                                &named_types,
                            )?),
                        )?;
                        push_source_type(builder, interface.as_deref(), definition);
                    }
                    ItemKind::Mod { .. }
                    | ItemKind::ExternBlock { .. }
                    | ItemKind::Use { .. }
                    | ItemKind::Trait(_)
                    | ItemKind::Impl(_) => {}
                }
            }
        }

        builders
            .into_iter()
            .map(|(name, builder)| {
                let interfaces = builder
                    .interfaces
                    .into_iter()
                    .map(|(name, interface)| {
                        InterfaceDescriptor::new(name, interface.functions)?
                            .with_types(interface.types)
                            .map_err(anyhow::Error::from)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?;
                ModuleDescriptor::new(
                    name,
                    package.package.version.clone(),
                    builder.functions,
                    interfaces,
                )?
                .with_types(builder.types)
                .map_err(Into::into)
            })
            .collect()
    }
}

fn push_source_type(
    builder: &mut SourceModuleDescriptorBuilder,
    interface: Option<&str>,
    definition: TypeDefinitionDescriptor,
) {
    match interface {
        Some(interface) => builder
            .interfaces
            .entry(interface.to_string())
            .or_default()
            .types
            .push(definition),
        None => builder.types.push(definition),
    }
}

fn package_type_name(package: &PackageManifest, module_path: &[String], name: &str) -> String {
    let package = package
        .package
        .name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("{package}_{}_{}", module_path.join("_"), name)
}

/// Describe a type in a host declaration with unqualified type names.
pub fn host_type_descriptor(ty: &TypeExpr) -> anyhow::Result<TypeDescriptor> {
    source_type_descriptor(ty, &[], &HashMap::new())
}

fn source_type_descriptor(
    ty: &TypeExpr,
    module_path: &[String],
    named_types: &HashMap<(Vec<String>, String), String>,
) -> anyhow::Result<TypeDescriptor> {
    match &ty.kind {
        TypeExprKind::Named(name) => match name.name.as_str() {
            "i32" => Ok(TypeDescriptor::I32),
            "i64" => Ok(TypeDescriptor::I64),
            "f64" => Ok(TypeDescriptor::F64),
            "bool" => Ok(TypeDescriptor::Bool),
            "String" => Ok(TypeDescriptor::String),
            "Json" | "JsValue" => Ok(TypeDescriptor::Json),
            local => Ok(TypeDescriptor::Named(
                named_types
                    .get(&(module_path.to_vec(), local.to_string()))
                    .cloned()
                    .unwrap_or_else(|| local.to_string()),
            )),
        },
        TypeExprKind::Array(element) => Ok(TypeDescriptor::list(source_type_descriptor(
            element,
            module_path,
            named_types,
        )?)),
        TypeExprKind::Tuple(elements) if elements.is_empty() => Ok(TypeDescriptor::Unit),
        TypeExprKind::Tuple(elements) => Ok(TypeDescriptor::Tuple(
            elements
                .iter()
                .map(|element| source_type_descriptor(element, module_path, named_types))
                .collect::<anyhow::Result<Vec<_>>>()?,
        )),
        TypeExprKind::Generic { name, args } if name.name == "Option" && args.len() == 1 => Ok(
            TypeDescriptor::option(source_type_descriptor(&args[0], module_path, named_types)?),
        ),
        TypeExprKind::Generic { name, args } if name.name == "Result" && args.len() == 2 => {
            Ok(TypeDescriptor::result(
                source_type_descriptor(&args[0], module_path, named_types)?,
                source_type_descriptor(&args[1], module_path, named_types)?,
            ))
        }
        TypeExprKind::Generic { name, .. } => {
            anyhow::bail!("unsupported public generic type `{}`", name.name)
        }
        TypeExprKind::Function { .. } => {
            anyhow::bail!("function types cannot cross a package module boundary")
        }
        TypeExprKind::ImplTrait { .. } => {
            anyhow::bail!("`impl Trait` cannot cross a package module boundary")
        }
    }
}

/// Render a typed module descriptor as a trusted Husk declaration source.
pub fn module_declaration_source(module: &ModuleDescriptor) -> anyhow::Result<String> {
    let mut source = String::new();
    for definition in module.types.iter().chain(
        module
            .interfaces
            .iter()
            .flat_map(|interface| &interface.types),
    ) {
        push_type_definition(&mut source, definition);
    }
    source.push_str("extern \"husk\" {\n");
    if module_uses_json(module) {
        source.push_str("    struct Json;\n");
    }
    push_doc_comments(&mut source, "    ", module.documentation.as_deref());
    source.push_str("    mod global ");
    source.push_str(module.name.as_str());
    source.push_str(" {\n");

    let mut names = HashSet::new();
    for function in &module.functions {
        if !names.insert(function.name.as_str()) {
            anyhow::bail!(
                "duplicate dispatch name `{}` in module `{}`",
                function.name,
                module.name
            );
        }
        push_function_declaration(&mut source, function);
    }
    for interface in &module.interfaces {
        for function in &interface.functions {
            if !names.insert(function.name.as_str()) {
                anyhow::bail!(
                    "qualified functions in module `{}` normalize to duplicate dispatch name `{}`",
                    module.name,
                    function.name
                );
            }
            push_function_declaration(&mut source, function);
        }
    }
    source.push_str("    }\n}\n");
    Ok(source)
}

/// Parse a typed module descriptor into the declaration AST used by semantic analysis.
pub fn module_declaration_ast(module: &ModuleDescriptor) -> anyhow::Result<File> {
    let source = module_declaration_source(module)?;
    let parsed = husk_parser::parse_str(&source);
    if !parsed.errors.is_empty() {
        let messages = parsed
            .errors
            .iter()
            .map(|error| error.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        anyhow::bail!(
            "module descriptor `{}` could not become a Husk declaration: {messages}",
            module.name
        );
    }
    parsed
        .file
        .ok_or_else(|| anyhow::anyhow!("module descriptor parser returned no declaration AST"))
}

fn push_type_definition(source: &mut String, definition: &TypeDefinitionDescriptor) {
    match &definition.kind {
        TypeDefinitionKind::Alias(ty) => {
            source.push_str("type ");
            source.push_str(&definition.name);
            source.push_str(" = ");
            push_type_declaration(source, ty);
            source.push_str(";\n");
        }
        TypeDefinitionKind::Record(fields) => {
            source.push_str("struct ");
            source.push_str(&definition.name);
            source.push_str(" {\n");
            for field in fields {
                source.push_str("    ");
                source.push_str(&field.name);
                source.push_str(": ");
                push_type_declaration(source, &field.ty);
                source.push_str(",\n");
            }
            source.push_str("}\n");
        }
        TypeDefinitionKind::Enum(cases) => {
            source.push_str("enum ");
            source.push_str(&definition.name);
            source.push_str(" {\n");
            for case in cases {
                source.push_str("    ");
                source.push_str(case);
                source.push_str(",\n");
            }
            source.push_str("}\n");
        }
        TypeDefinitionKind::Variant(cases) => {
            source.push_str("enum ");
            source.push_str(&definition.name);
            source.push_str(" {\n");
            for case in cases {
                source.push_str("    ");
                source.push_str(&case.name);
                if let Some(payload) = &case.payload {
                    source.push('(');
                    push_type_declaration(source, payload);
                    source.push(')');
                }
                source.push_str(",\n");
            }
            source.push_str("}\n");
        }
        TypeDefinitionKind::Resource => {
            source.push_str("struct ");
            source.push_str(&definition.name);
            source.push_str(" {}\n");
        }
    }
}

fn push_function_declaration(source: &mut String, function: &FunctionDescriptor) {
    push_doc_comments(source, "        ", function.documentation.as_deref());
    source.push_str("        fn ");
    source.push_str(&function.name);
    source.push('(');
    for (index, parameter) in function.parameters.iter().enumerate() {
        if index > 0 {
            source.push_str(", ");
        }
        source.push_str(&parameter.name);
        source.push_str(": ");
        push_type_declaration(source, &parameter.ty);
    }
    source.push_str(") -> ");
    push_type_declaration(source, &function.result);
    source.push_str(";\n");
}

fn push_doc_comments(source: &mut String, indent: &str, documentation: Option<&str>) {
    let Some(documentation) = documentation else {
        return;
    };
    for line in documentation.lines() {
        source.push_str(indent);
        source.push_str("///");
        if !line.is_empty() {
            source.push(' ');
            source.push_str(line);
        }
        source.push('\n');
    }
}

fn push_type_declaration(source: &mut String, ty: &TypeDescriptor) {
    match ty {
        TypeDescriptor::Unit => source.push_str("()"),
        TypeDescriptor::Bool => source.push_str("bool"),
        TypeDescriptor::I32 => source.push_str("i32"),
        TypeDescriptor::I64 => source.push_str("i64"),
        TypeDescriptor::F64 => source.push_str("f64"),
        TypeDescriptor::String => source.push_str("String"),
        TypeDescriptor::Json => source.push_str("Json"),
        TypeDescriptor::List(element) => {
            source.push('[');
            push_type_declaration(source, element);
            source.push(']');
        }
        TypeDescriptor::Tuple(elements) => {
            husk_ast::type_syntax::push_tuple(source, elements.iter(), push_type_declaration)
        }
        TypeDescriptor::Option(element) => {
            source.push_str("Option<");
            push_type_declaration(source, element);
            source.push('>');
        }
        TypeDescriptor::Result { ok, error } => {
            source.push_str("Result<");
            push_type_declaration(source, ok);
            source.push_str(", ");
            push_type_declaration(source, error);
            source.push('>');
        }
        TypeDescriptor::Named(name)
        | TypeDescriptor::OwnResource(name)
        | TypeDescriptor::BorrowResource(name) => source.push_str(name),
    }
}

fn module_uses_json(module: &ModuleDescriptor) -> bool {
    let function_uses_json = module
        .functions
        .iter()
        .chain(
            module
                .interfaces
                .iter()
                .flat_map(|interface| &interface.functions),
        )
        .any(|function| {
            type_uses_json(&function.result)
                || function
                    .parameters
                    .iter()
                    .any(|parameter| type_uses_json(&parameter.ty))
        });
    function_uses_json
        || module
            .types
            .iter()
            .chain(
                module
                    .interfaces
                    .iter()
                    .flat_map(|interface| &interface.types),
            )
            .any(type_definition_uses_json)
}

fn type_definition_uses_json(definition: &TypeDefinitionDescriptor) -> bool {
    match &definition.kind {
        TypeDefinitionKind::Alias(ty) => type_uses_json(ty),
        TypeDefinitionKind::Record(fields) => fields.iter().any(|field| type_uses_json(&field.ty)),
        TypeDefinitionKind::Enum(_) => false,
        TypeDefinitionKind::Variant(cases) => cases
            .iter()
            .filter_map(|case| case.payload.as_ref())
            .any(type_uses_json),
        TypeDefinitionKind::Resource => false,
    }
}

fn type_uses_json(ty: &TypeDescriptor) -> bool {
    match ty {
        TypeDescriptor::Json => true,
        TypeDescriptor::List(element) | TypeDescriptor::Option(element) => type_uses_json(element),
        TypeDescriptor::Tuple(elements) => elements.iter().any(type_uses_json),
        TypeDescriptor::Result { ok, error } => type_uses_json(ok) || type_uses_json(error),
        TypeDescriptor::Unit
        | TypeDescriptor::Bool
        | TypeDescriptor::I32
        | TypeDescriptor::I64
        | TypeDescriptor::F64
        | TypeDescriptor::String
        | TypeDescriptor::OwnResource(_)
        | TypeDescriptor::BorrowResource(_)
        | TypeDescriptor::Named(_) => false,
    }
}
