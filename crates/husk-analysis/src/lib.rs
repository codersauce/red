//! Incremental, editor-oriented analysis for Husk source.
//!
//! This crate deliberately stops before HIR lowering and execution. It accepts
//! unsaved source revisions, retains recovered syntax, and exposes stable
//! navigation data for protocol adapters such as `husk-lsp`.

mod calls;
pub use calls::CallEdge;
mod environment;
mod formatter;
mod symbols;
pub use environment::LanguageHost;
use environment::{Environment, parse_declaration};

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use husk_ast::{File, SetFilePath, Span};
use husk_package::{
    PackageLimits, PackageManifest, ResolvedPackage, SourceSelection, discover_manifest,
    module_declaration_ast,
};
use husk_semantic::{
    HoverInfo, SemanticOptions, SemanticProfile, SemanticResult, analyze_for_navigation,
};
use husk_types::ModuleDescriptor;

pub use formatter::format_source;
pub use husk_ast::source::{LineIndex, Position, PositionRange};
pub use symbols::{Symbol, SymbolId, SymbolKind, SymbolOccurrence};

const MAX_WORKSPACE_DOCUMENTS: usize = 256;
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;

/// Diagnostic severity independent of a transport protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
}

/// One parser, semantic, package, or extension diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisDiagnostic {
    pub code: String,
    pub message: String,
    pub span: std::ops::Range<usize>,
    pub severity: DiagnosticSeverity,
    pub source: &'static str,
}

/// Immutable source and analysis products for one document revision.
pub struct Document {
    overlay: bool,
    generated: bool,
    disabled: Vec<std::ops::Range<usize>>,
    path: PathBuf,
    module_path: Vec<String>,
    version: i32,
    text: Arc<str>,
    syntax: File,
    line_index: LineIndex,
    semantic: SemanticResult,
    diagnostics: Vec<AnalysisDiagnostic>,
    symbols: Vec<Symbol>,
    occurrences: Vec<SymbolOccurrence>,
    calls: Vec<husk_semantic::SourceCall>,
    shorthand_fields: HashSet<std::ops::Range<usize>>,
}

impl Document {
    /// Whether a byte lies in enabled source for the current profile.
    pub fn is_active(&self, byte: usize) -> bool {
        !self.disabled.iter().any(|r| r.contains(&byte))
    }

    pub fn is_overlay(&self) -> bool {
        self.overlay
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn module_path(&self) -> &[String] {
        &self.module_path
    }

    #[must_use]
    pub fn version(&self) -> i32 {
        self.version
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn syntax(&self) -> &File {
        &self.syntax
    }

    #[must_use]
    pub fn line_index(&self) -> &LineIndex {
        &self.line_index
    }

    #[must_use]
    pub fn semantic(&self) -> &SemanticResult {
        &self.semantic
    }

    #[must_use]
    pub fn diagnostics(&self) -> &[AnalysisDiagnostic] {
        &self.diagnostics
    }

    #[must_use]
    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    #[must_use]
    pub fn occurrences(&self) -> &[SymbolOccurrence] {
        &self.occurrences
    }

    /// Tightest declaration or use beneath the cursor, including its trailing edge.
    pub fn occurrence_at(&self, byte: usize) -> Option<&SymbolOccurrence> {
        self.occurrences
            .iter()
            .filter(|o| o.span.start <= byte && byte <= o.span.end)
            .min_by_key(|o| (o.span.len(), !o.is_definition))
    }

    pub fn rename_text(&self, occurrence: &SymbolOccurrence, new_name: &str) -> String {
        if self.shorthand_fields.contains(&occurrence.span)
            && let Some(field) = self.text.get(occurrence.span.clone())
        {
            format!("{field}: {new_name}")
        } else {
            new_name.to_owned()
        }
    }

    #[must_use]
    pub fn byte_offset(&self, position: Position) -> Option<usize> {
        self.line_index.byte_offset(&self.text, position)
    }

    #[must_use]
    pub fn position_range(&self, range: &std::ops::Range<usize>) -> PositionRange {
        self.line_index.range(&self.text, range)
    }

    #[must_use]
    pub fn hover(&self, byte_offset: usize) -> Option<&HoverInfo> {
        self.semantic
            .hover_info
            .iter()
            .filter(|((start, end), _)| *start <= byte_offset && byte_offset <= *end)
            .min_by_key(|((start, end), _)| end.saturating_sub(*start))
            .map(|(_, hover)| hover)
    }
}

struct PackageGraph {
    manifest: PackageManifest,
    paths: HashSet<PathBuf>,
}

impl PackageGraph {
    fn select(
        &self,
        documents: &BTreeMap<PathBuf, Document>,
        flags: Option<&HashSet<String>>,
    ) -> (anyhow::Result<Vec<ModuleDescriptor>>, HashSet<PathBuf>) {
        let selection = SourceSelection::new(
            self.paths
                .iter()
                .filter_map(|path| documents.get(path))
                .map(|doc| (doc.module_path.as_slice(), &doc.syntax)),
            flags,
        );
        let inactive = self
            .paths
            .iter()
            .filter(|path| {
                documents
                    .get(*path)
                    .is_some_and(|doc| selection.get(&doc.module_path).is_none())
            })
            .cloned()
            .collect();
        (selection.descriptors(&self.manifest), inactive)
    }
}

/// Mutable analysis state for one LSP workspace.
pub struct Workspace {
    environment: Option<Environment>,
    surface_revision: u64,
    indexed: bool,
    package: Option<PackageGraph>,
    inactive: HashSet<PathBuf>,
    descriptors: Vec<ModuleDescriptor>,
    external_declarations: Vec<File>,
    root: PathBuf,
    profile: SemanticProfile,
    cfg_flags: HashSet<String>,
    declarations: Vec<File>,
    trusted_declarations: Vec<File>,
    external_modules: Vec<ModuleDescriptor>,
    documents: BTreeMap<PathBuf, Document>,
    package_diagnostics: Vec<AnalysisDiagnostic>,
}

fn normalize_root(path: &Path) -> anyhow::Result<PathBuf> {
    path.canonicalize()
        .with_context(|| format!("resolve Husk workspace `{}`", path.display()))
}

impl Workspace {
    /// Open a workspace and index its bounded Husk source set.
    pub fn open(root: impl AsRef<Path>, profile: SemanticProfile) -> anyhow::Result<Self> {
        let root = normalize_root(root.as_ref())?;
        let mut workspace = Self::empty(root, profile);
        workspace.refresh_disk()?;
        Ok(workspace)
    }

    /// Index source files while an external provider supplies the verified dependencies.
    pub fn open_indexed(
        root: &Path,
        profile: SemanticProfile,
        modules: Vec<ModuleDescriptor>,
        stubs: Vec<(PathBuf, String)>,
    ) -> anyhow::Result<Self> {
        let mut workspace = Self::empty(normalize_root(root)?, profile);
        workspace.refresh_dependencies(modules, stubs)?;
        Ok(workspace)
    }

    fn empty(root: PathBuf, profile: SemanticProfile) -> Self {
        Self {
            environment: None,
            package: None,
            surface_revision: 0,
            indexed: false,
            inactive: HashSet::new(),
            descriptors: Vec::new(),
            external_declarations: Vec::new(),
            root,
            profile,
            cfg_flags: HashSet::new(),
            declarations: Vec::new(),
            trusted_declarations: Vec::new(),
            external_modules: Vec::new(),
            documents: BTreeMap::new(),
            package_diagnostics: Vec::new(),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn profile(&self) -> SemanticProfile {
        self.environment
            .as_ref()
            .and_then(Environment::package_profile)
            .unwrap_or(self.profile)
    }

    /// Changes whenever an edit or configuration refresh invalidates other documents.
    pub fn surface_revision(&self) -> u64 {
        self.surface_revision
    }

    pub fn set_profile(&mut self, profile: SemanticProfile) {
        let overridden = self
            .environment
            .as_mut()
            .is_some_and(|environment| environment.override_profile(profile));
        if self.profile != profile || overridden {
            self.profile = profile;
            self.update_surface();
            self.reanalyze();
        }
    }

    pub fn set_cfg_flags(&mut self, flags: impl IntoIterator<Item = String>) {
        let flags = flags.into_iter().collect();
        if self.cfg_flags != flags {
            self.cfg_flags = flags;
            self.update_surface();
            self.reanalyze();
        }
    }

    /// Replace the external typed module surface visible to every document.
    pub fn set_external_modules(&mut self, modules: Vec<ModuleDescriptor>) -> anyhow::Result<()> {
        self.install_modules(modules)?;
        self.set_host_declarations();
        self.reanalyze();
        Ok(())
    }

    fn install_modules(&mut self, modules: Vec<ModuleDescriptor>) -> anyhow::Result<()> {
        let mut declarations = Vec::new();
        for module in &modules {
            module.validate()?;
            declarations.push(module_declaration_ast(module)?);
        }
        self.external_modules = modules;
        self.external_declarations = declarations;
        Ok(())
    }

    /// Select plugin language semantics and host declarations for this workspace.
    /// Directory packages share the manifest profile, loose scripts select it individually.
    pub fn set_language_host(
        &mut self,
        host: LanguageHost,
        explicit: Option<SemanticProfile>,
        loose: SemanticProfile,
        registered: Vec<PathBuf>,
    ) -> anyhow::Result<()> {
        self.environment = Some(Environment::new(
            host, &self.root, explicit, loose, registered,
        )?);
        self.set_host_declarations();
        self.update_surface();
        self.reanalyze();
        Ok(())
    }

    /// Replace trusted host declaration sources, such as Red's plugin API.
    pub fn set_trusted_declaration_sources(
        &mut self,
        sources: impl IntoIterator<Item = String>,
    ) -> anyhow::Result<()> {
        self.trusted_declarations = sources
            .into_iter()
            .map(|s| parse_declaration(&s))
            .collect::<anyhow::Result<_>>()?;
        self.set_host_declarations();
        self.reanalyze();
        Ok(())
    }

    #[must_use]
    pub fn external_modules(&self) -> &[ModuleDescriptor] {
        &self.external_modules
    }

    #[must_use]
    pub fn package_diagnostics(&self) -> &[AnalysisDiagnostic] {
        &self.package_diagnostics
    }

    #[must_use]
    pub fn document(&self, path: impl AsRef<Path>) -> Option<&Document> {
        self.documents.get(&normalize_path(path.as_ref()).ok()?)
    }

    pub fn documents(&self) -> impl Iterator<Item = &Document> {
        self.documents.values()
    }

    /// Insert or replace an unsaved source revision.
    pub fn update(
        &mut self,
        path: impl AsRef<Path>,
        version: i32,
        text: impl Into<Arc<str>>,
    ) -> anyhow::Result<&Document> {
        let path = normalize_path(path.as_ref())?;
        if self.insert_text(&path, version, text.into(), true)? {
            if self
                .package
                .as_ref()
                .is_some_and(|p| p.paths.contains(&path))
                && self.update_surface()
            {
                self.reanalyze();
            } else {
                let doc = self.documents.get_mut(&path).expect("just inserted");
                doc.analyze_in(
                    self.profile,
                    &self.cfg_flags,
                    &self.declarations,
                    self.environment.as_mut(),
                    self.package
                        .as_ref()
                        .is_some_and(|p| p.paths.contains(&path)),
                    self.inactive.contains(&path),
                );
            }
        }
        Ok(&self.documents[&path])
    }

    fn ensure_workspace_path(&self, path: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            path.starts_with(&self.root),
            "Husk document `{}` is outside workspace `{}`",
            path.display(),
            self.root.display()
        );
        Ok(())
    }

    fn insert_text(
        &mut self,
        path: &Path,
        version: i32,
        text: Arc<str>,
        overlay: bool,
    ) -> anyhow::Result<bool> {
        self.ensure_workspace_path(path)?;
        anyhow::ensure!(
            text.len() <= MAX_DOCUMENT_BYTES,
            "Husk document `{}` is {} bytes; maximum is {}",
            path.display(),
            text.len(),
            MAX_DOCUMENT_BYTES
        );
        if let Some(doc) = self.documents.get_mut(path)
            && doc.text == text
        {
            doc.overlay = overlay;
            doc.version = version;
            return Ok(false);
        }
        let module_path = self
            .documents
            .get(path)
            .map(|document| document.module_path.clone())
            .unwrap_or_else(|| infer_module_path(&self.root, path));
        let mut doc = Document::parse(path.to_path_buf(), module_path, text);
        doc.overlay = overlay;
        doc.generated = self.documents.get(path).is_some_and(|old| old.generated);
        doc.version = version;
        self.documents.insert(path.to_path_buf(), doc);
        Ok(true)
    }

    /// Drop an in-memory revision and reload the on-disk source when present.
    pub fn close(&mut self, path: impl AsRef<Path>) -> anyhow::Result<()> {
        let path = normalize_path(path.as_ref())?;
        if path.is_file() {
            self.ensure_workspace_path(&path)?;
            let text = husk_package::read_document_text(&path, MAX_DOCUMENT_BYTES as u64)
                .with_context(|| format!("read Husk document `{}`", path.display()))?;
            self.update(&path, 0, Arc::<str>::from(text))?;
            self.documents
                .get_mut(&path)
                .expect("reloaded document")
                .overlay = false;
        } else {
            self.documents.remove(&path);
            if self
                .package
                .as_ref()
                .is_some_and(|p| p.paths.contains(&path))
                && self.update_surface()
            {
                self.reanalyze();
            }
        }
        Ok(())
    }

    /// Reload source and package declarations without changing open overlays.
    pub fn refresh_disk(&mut self) -> anyhow::Result<()> {
        let mut next = self.read_disk(self.indexed)?;
        for doc in self.documents.values().filter(|doc| doc.generated) {
            next.insert_generated(&doc.path, Arc::clone(&doc.text))?;
        }
        next.external_modules = std::mem::take(&mut self.external_modules);
        next.external_declarations = std::mem::take(&mut self.external_declarations);
        self.finish_refresh(next);
        Ok(())
    }

    /// Publish refreshed physical files, dependency modules and their navigation
    /// stubs as one analysis revision, retaining every unsaved user document.
    pub fn refresh_dependencies(
        &mut self,
        modules: Vec<ModuleDescriptor>,
        stubs: Vec<(PathBuf, String)>,
    ) -> anyhow::Result<()> {
        let mut next = self.read_disk(true)?;
        next.install_modules(modules)?;
        for (path, text) in stubs {
            next.insert_generated(&normalize_path(&path)?, text.into())?;
        }
        self.finish_refresh(next);
        Ok(())
    }

    fn insert_generated(&mut self, path: &Path, text: Arc<str>) -> anyhow::Result<()> {
        self.insert_text(path, 0, text, false)?;
        self.documents
            .get_mut(path)
            .expect("inserted dependency")
            .generated = true;
        Ok(())
    }

    fn read_disk(&self, indexed: bool) -> anyhow::Result<Self> {
        let mut next = Self::empty(self.root.clone(), self.profile);
        next.surface_revision = self.surface_revision;
        next.cfg_flags = self.cfg_flags.clone();
        next.indexed = indexed;
        next.load_disk()?;
        for doc in self
            .documents
            .values()
            .filter(|doc| doc.overlay && !doc.generated)
        {
            next.insert_text(&doc.path, doc.version, Arc::clone(&doc.text), true)?;
        }
        Ok(next)
    }

    fn finish_refresh(&mut self, mut next: Self) {
        if let Some(mut env) = self.environment.take() {
            env.refresh(&next.root);
            next.environment = Some(env);
        }
        next.trusted_declarations = std::mem::take(&mut self.trusted_declarations);
        next.set_host_declarations();
        next.update_surface();
        next.reanalyze();
        *self = next;
    }

    fn load_disk(&mut self) -> anyhow::Result<()> {
        let Ok(manifest) = discover_manifest(&self.root) else {
            return self.load_loose_sources();
        };
        let limits = PackageLimits::default();
        let package = if self.indexed {
            husk_package::SourceGraph::open(&manifest, limits)
                .map(|graph| (graph.manifest, graph.modules))
        } else {
            ResolvedPackage::open(&manifest, limits).map(|p| (p.manifest, p.modules))
        };
        let (manifest, modules) = match package {
            Ok(package) => package,
            Err(error) => {
                self.package_error(error);
                return self.load_loose_sources();
            }
        };
        for module in modules {
            self.documents.insert(
                module.canonical_path.clone(),
                Document::from_syntax(
                    module.canonical_path,
                    module.module_path,
                    module.source,
                    module.syntax,
                    Vec::new(),
                ),
            );
        }
        self.package = Some(PackageGraph {
            manifest,
            paths: self.documents.keys().cloned().collect(),
        });
        Ok(())
    }

    fn package_error(&mut self, error: impl std::fmt::Display) {
        self.package_diagnostics.push(AnalysisDiagnostic {
            code: "HUSK-PKG0001".into(),
            message: error.to_string(),
            span: 0..0,
            severity: DiagnosticSeverity::Error,
            source: "husk-package",
        });
    }

    #[must_use]
    pub fn symbol_at(&self, path: &Path, byte_offset: usize) -> Option<&Symbol> {
        let occurrence = self.document(path)?.occurrence_at(byte_offset)?;
        self.symbol_by_id(&occurrence.id)
    }

    #[must_use]
    pub fn symbol_by_id(&self, id: &SymbolId) -> Option<&Symbol> {
        self.documents()
            .flat_map(Document::symbols)
            .find(|symbol| &symbol.id == id)
    }

    #[must_use]
    pub fn definition(&self, id: &SymbolId) -> Option<(&Document, &Symbol)> {
        self.documents().find_map(|document| {
            document
                .symbols
                .iter()
                .find(|symbol| &symbol.id == id)
                .map(|symbol| (document, symbol))
        })
    }

    #[must_use]
    pub fn symbol_named(&self, name: &str) -> Option<(&Document, &Symbol)> {
        self.find_named(name, |_| true)
    }

    /// Validate spelling against source syntax and, for public signatures,
    /// the typed export contract consumed by external modules.
    pub fn validate_rename(
        &self,
        document: &Document,
        symbol: &Symbol,
        new_name: &str,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            husk_lexer::is_valid_identifier(new_name),
            "`{new_name}` is not a valid Husk identifier"
        );
        if self
            .package
            .as_ref()
            .is_some_and(|pkg| pkg.paths.contains(document.path()))
            && !document.module_path().is_empty()
            && document.syntax.items.iter().any(|item| {
                if item.visibility != husk_ast::Visibility::Public {
                    return false;
                }
                match &item.kind {
                    husk_ast::ItemKind::Fn { name, params, .. } => {
                        name.span.range == symbol.span
                            || params.iter().any(|p| p.name.span.range == symbol.span)
                    }
                    husk_ast::ItemKind::Struct { .. }
                    | husk_ast::ItemKind::Enum { .. }
                    | husk_ast::ItemKind::TypeAlias { .. } => {
                        item.span.range.contains(&symbol.span.start)
                    }
                    _ => false,
                }
            })
        {
            husk_types::validate_identifier(new_name, "exported symbol")?;
        }
        Ok(())
    }

    pub fn nonlocal_named(&self, name: &str) -> Option<(&Document, &Symbol)> {
        self.find_named(name, |s| !s.is_local())
    }

    fn find_named(
        &self,
        name: &str,
        matches: impl Fn(&Symbol) -> bool,
    ) -> Option<(&Document, &Symbol)> {
        self.documents().find_map(|document| {
            document
                .symbols
                .iter()
                .find(|symbol| {
                    (symbol.name == name || symbol.qualified_name == name) && matches(symbol)
                })
                .map(|symbol| (document, symbol))
        })
    }

    #[must_use]
    pub fn references(&self, id: &SymbolId) -> Vec<&SymbolOccurrence> {
        self.documents()
            .flat_map(Document::occurrences)
            .filter(|occurrence| &occurrence.id == id)
            .collect()
    }

    #[must_use]
    pub fn workspace_symbols(&self, query: &str) -> Vec<(&Path, &Symbol)> {
        let query = query.to_ascii_lowercase();
        let mut symbols = self
            .documents()
            .flat_map(|document| {
                document.symbols.iter().filter_map(|symbol| {
                    (query.is_empty()
                        || symbol.name.to_ascii_lowercase().contains(&query)
                        || symbol.qualified_name.to_ascii_lowercase().contains(&query))
                    .then_some((document.path(), symbol))
                })
            })
            .collect::<Vec<_>>();
        symbols.sort_by(|left, right| {
            left.1
                .name
                .cmp(&right.1.name)
                .then_with(|| left.0.cmp(right.0))
                .then_with(|| left.1.span.start.cmp(&right.1.span.start))
        });
        symbols
    }

    #[must_use]
    pub fn completions(&self, path: &Path, prefix: &str) -> Vec<&Symbol> {
        let prefix = prefix.to_ascii_lowercase();
        let mut seen = HashSet::new();
        let mut symbols = self
            .documents()
            .flat_map(Document::symbols)
            .filter(|symbol| {
                (prefix.is_empty() || symbol.name.to_ascii_lowercase().starts_with(&prefix))
                    && seen.insert((symbol.name.clone(), symbol.kind, symbol.container.clone()))
            })
            .collect::<Vec<_>>();
        let local_symbols = self
            .document(path)
            .map(|document| {
                document
                    .symbols
                    .iter()
                    .map(|symbol| &symbol.id)
                    .collect::<HashSet<_>>()
            })
            .unwrap_or_default();
        symbols.sort_by(|left, right| {
            let left_local = local_symbols.contains(&left.id);
            let right_local = local_symbols.contains(&right.id);
            right_local
                .cmp(&left_local)
                .then_with(|| left.name.cmp(&right.name))
        });
        symbols
    }

    fn load_loose_sources(&mut self) -> anyhow::Result<()> {
        let mut paths = Vec::new();
        collect_husk_files(&self.root, &mut paths)?;
        paths.sort();
        anyhow::ensure!(
            paths.len() <= MAX_WORKSPACE_DOCUMENTS,
            "Husk workspace contains {} source files; maximum is {}",
            paths.len(),
            MAX_WORKSPACE_DOCUMENTS
        );
        for path in paths {
            let text = husk_package::read_document_text(&path, MAX_DOCUMENT_BYTES as u64)
                .with_context(|| format!("read Husk document `{}`", path.display()))?;
            self.insert_text(&path, 0, Arc::from(text), false)?;
        }
        Ok(())
    }

    fn set_host_declarations(&mut self) {
        self.declarations.truncate(self.descriptors.len());
        self.declarations
            .extend(self.trusted_declarations.iter().cloned());
        self.declarations
            .extend(self.external_declarations.iter().cloned());
        if let Some(env) = self.environment.as_mut() {
            env.set_declarations(
                &self.declarations[..self.descriptors.len()],
                &self.trusted_declarations,
                &self.external_declarations,
            );
        }
    }

    /// Only a change to the exported surface or module reachability needs
    /// workspace-wide analysis after an edit.
    fn update_surface(&mut self) -> bool {
        let Some(package) = &self.package else {
            return false;
        };
        let (descriptors, inactive) = package.select(
            &self.documents,
            self.profile().executable_flags(&self.cfg_flags),
        );
        let changed = self.inactive != inactive;
        self.inactive = inactive;
        let previous = std::mem::take(&mut self.package_diagnostics);
        let descriptors = descriptors.unwrap_or_else(|error| {
            self.package_error(error);
            Vec::new()
        });
        if descriptors == self.descriptors {
            return changed || previous != self.package_diagnostics;
        }
        match descriptors
            .iter()
            .map(module_declaration_ast)
            .collect::<anyhow::Result<Vec<_>>>()
        {
            Ok(decls) => {
                self.descriptors = descriptors;
                self.declarations = decls;
            }
            Err(error) => {
                self.package_error(error);
                self.descriptors.clear();
                self.declarations.clear();
            }
        }
        self.set_host_declarations();
        true
    }

    fn reanalyze(&mut self) {
        self.surface_revision = self.surface_revision.wrapping_add(1);
        for (path, document) in &mut self.documents {
            document.analyze_in(
                self.profile,
                &self.cfg_flags,
                &self.declarations,
                self.environment.as_mut(),
                self.package
                    .as_ref()
                    .is_some_and(|p| p.paths.contains(path)),
                self.inactive.contains(path),
            );
        }
    }
}

impl Document {
    fn parse(path: PathBuf, module_path: Vec<String>, text: Arc<str>) -> Self {
        let parsed = husk_parser::parse_str(&text);
        let syntax = parsed
            .file
            .expect("the recovery parser always returns a Husk file");
        let diagnostics = parsed
            .errors
            .into_iter()
            .map(|error| AnalysisDiagnostic {
                code: "HUSK-P0001".to_string(),
                message: error.message,
                span: error.span.range,
                severity: DiagnosticSeverity::Error,
                source: "husk-parser",
            })
            .collect::<Vec<_>>();
        Self::from_syntax(path, module_path, text, syntax, diagnostics)
    }

    fn from_syntax(
        path: PathBuf,
        module_path: Vec<String>,
        text: Arc<str>,
        mut syntax: File,
        diagnostics: Vec<AnalysisDiagnostic>,
    ) -> Self {
        syntax.set_file_path(Arc::from(path.to_string_lossy().as_ref()));
        let line_index = LineIndex::new(&text);
        Self {
            overlay: false,
            generated: false,
            disabled: Vec::new(),
            path,
            module_path,
            text,
            syntax,
            diagnostics,
            line_index,
            version: 0,
            semantic: SemanticResult::default(),
            symbols: Vec::new(),
            occurrences: Vec::new(),
            calls: Vec::new(),
            shorthand_fields: HashSet::new(),
        }
    }

    fn clear_analysis(&mut self) {
        self.disabled.clear();
        self.disabled.push(0..self.text.len() + 1);
        self.semantic = SemanticResult::default();
        self.symbols.clear();
        self.occurrences.clear();
        self.calls.clear();
        self.shorthand_fields.clear();
        self.diagnostics.retain(|d| d.source == "husk-parser");
    }

    fn analyze(
        &mut self,
        profile: SemanticProfile,
        cfg_flags: &HashSet<String>,
        declarations: &[File],
    ) {
        let diagnostics = &mut self.diagnostics;
        diagnostics.retain(|d| d.source == "husk-parser");
        let syntax = self.syntax.configured(profile.executable_flags(cfg_flags));
        self.disabled.clear();
        if let std::borrow::Cow::Owned(_) = syntax {
            self.disabled.extend(
                self.syntax
                    .items
                    .iter()
                    .filter(|i| !i.is_enabled(cfg_flags))
                    .map(|i| i.span.range.clone()),
            );
        }

        let (semantic, local_syntax) = analyze_for_navigation(
            &syntax,
            declarations,
            SemanticOptions {
                prelude: true,
                cfg_flags: cfg_flags.clone(),
                profile,
                module_path: self.module_path.clone(),
            },
        );
        diagnostics.extend(
            semantic
                .symbols
                .errors
                .iter()
                .chain(&semantic.type_errors)
                .map(|error| AnalysisDiagnostic {
                    code: "HUSK-T0001".to_string(),
                    message: error.message.clone(),
                    span: error.span.range.clone(),
                    severity: DiagnosticSeverity::Error,
                    source: "husk-semantic",
                }),
        );
        diagnostics.sort_by(|left, right| {
            left.span
                .start
                .cmp(&right.span.start)
                .then_with(|| left.span.end.cmp(&right.span.end))
                .then_with(|| left.message.cmp(&right.message))
        });
        diagnostics.dedup_by(|left, right| {
            left.code == right.code && left.message == right.message && left.span == right.span
        });
        (self.symbols, self.occurrences) = symbols::extract_symbols(
            &self.path,
            &self.module_path,
            &self.text,
            &syntax,
            &semantic,
            &local_syntax,
        );
        self.semantic = semantic;
        self.calls = local_syntax.calls.into_values().collect();
        self.shorthand_fields = local_syntax.shorthand_fields;
    }
}

fn collect_husk_files(directory: &Path, output: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    let mut entries = fs::read_dir(directory)
        .with_context(|| format!("read Husk workspace directory `{}`", directory.display()))?
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .with_context(|| format!("inspect `{}`", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(".git" | ".husk" | "target" | "vendor" | "node_modules")
            ) {
                continue;
            }
            collect_husk_files(&path, output)?;
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| matches!(extension, "hk" | "husk"))
        {
            output.push(path);
        }
    }
    Ok(())
}

/// Anchor a new document to its nearest existing ancestor so its key uses
/// the same symlink resolution and Windows prefix as the workspace root.
fn normalize_path(path: &Path) -> std::io::Result<PathBuf> {
    let mut prefix = path;
    let mut missing = Vec::new();
    loop {
        match prefix.canonicalize() {
            Ok(mut resolved) => {
                resolved.extend(missing.into_iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // file_name accepts a normal suffix and stops at an unresolved parent.
                let (Some(name), Some(parent)) = (prefix.file_name(), prefix.parent()) else {
                    return Err(error);
                };
                missing.push(name);
                prefix = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
            }
            Err(error) => return Err(error),
        }
    }
}

fn infer_module_path(root: &Path, path: &Path) -> Vec<String> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut components = relative
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if components
        .first()
        .is_some_and(|component| component == "src")
    {
        components.remove(0);
    }
    let Some(last) = components.last_mut() else {
        return Vec::new();
    };
    if let Some((stem, _)) = last.rsplit_once('.') {
        *last = stem.to_string();
    }
    if matches!(last.as_str(), "main" | "lib" | "mod") {
        components.pop();
    }
    components
}

/// Create a span constrained to a source revision.
#[must_use]
pub fn bounded_span(span: &Span, source_len: usize) -> std::ops::Range<usize> {
    span.range.start.min(source_len)..span.range.end.min(source_len)
}

#[cfg(test)]
mod tests {
    use husk_types::{FunctionDescriptor, TypeDescriptor, Version};

    use super::*;

    #[test]
    fn recovered_source_keeps_diagnostics_symbols_and_utf16_positions() {
        let root = tempfile::tempdir().expect("create fixture directory");
        let path = root.path().join("main.hk");
        fs::write(
            &path,
            "fn greet(name: String) -> String { name }\nfn broken(",
        )
        .expect("write source fixture");
        let workspace =
            Workspace::open(root.path(), SemanticProfile::Native).expect("open workspace");
        let document = workspace.document(&path).expect("fixture is indexed");

        assert!(!document.diagnostics().is_empty());
        assert!(
            document
                .symbols()
                .iter()
                .any(|symbol| symbol.name == "greet" && symbol.kind == SymbolKind::Function)
        );
    }

    #[test]
    fn unsaved_revisions_replace_disk_without_writing_it() {
        let root = tempfile::tempdir().expect("create fixture directory");
        let path = root.path().join("main.hk");
        fs::write(&path, "fn before() {}\n").expect("write source fixture");
        let mut workspace =
            Workspace::open(root.path(), SemanticProfile::Native).expect("open workspace");
        workspace
            .update(&path, 7, Arc::<str>::from("fn after() {}\n"))
            .expect("update overlay");

        let document = workspace.document(&path).expect("fixture is indexed");
        assert_eq!(document.version(), 7);
        assert!(
            document
                .symbols()
                .iter()
                .any(|symbol| symbol.name == "after")
        );
        assert_eq!(
            fs::read_to_string(&path).expect("read disk source"),
            "fn before() {}\n"
        );
    }

    #[test]
    fn nested_unsaved_files_share_the_canonical_workspace_key() {
        let root = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::open(root.path(), SemanticProfile::Native).unwrap();
        let relative = Path::new("pending").join("sources").join("flags.hk");
        let canonical = workspace.root().join(&relative);
        let via_parent = root.path().join("existing").join("..").join(&relative);
        fs::create_dir(root.path().join("existing")).unwrap();
        workspace.update(&via_parent, 7, "fn added() {}").unwrap();
        assert_eq!(workspace.document(&canonical).unwrap().version(), 7);
        workspace.update(&canonical, 8, "fn changed() {}").unwrap();
        assert_eq!(workspace.document(&via_parent).unwrap().version(), 8);
        workspace.close(&via_parent).unwrap();
        assert!(workspace.document(&canonical).is_none());
        assert!(!root.path().join("pending").exists());
        let outside = workspace
            .root()
            .join("pending")
            .join("..")
            .join("..")
            .join("outside.hk");
        assert!(workspace.update(&outside, 1, "").is_err());
    }

    #[test]
    fn unchanged_source_revision_reuses_existing_analysis_and_updates_version() {
        let root = tempfile::tempdir().expect("create fixture directory");
        let path = root.path().join("main.hk");
        let source = "fn unchanged() {}\n";
        fs::write(&path, source).expect("write source fixture");
        let mut workspace =
            Workspace::open(root.path(), SemanticProfile::Native).expect("open workspace");
        let original_symbols = workspace.document(&path).unwrap().symbols().as_ptr();

        let document = workspace
            .update(&path, 12, Arc::<str>::from(source))
            .expect("advance unchanged revision");

        assert_eq!(document.version(), 12);
        assert_eq!(document.symbols().as_ptr(), original_symbols);
    }

    #[test]
    fn unchanged_configuration_flags_do_not_reanalyze_documents() {
        let root = tempfile::tempdir().expect("create fixture directory");
        let path = root.path().join("main.hk");
        fs::write(&path, "fn unchanged() {}\n").expect("write source fixture");
        let mut workspace =
            Workspace::open(root.path(), SemanticProfile::Native).expect("open workspace");
        workspace.set_cfg_flags(["first".to_string(), "second".to_string()]);
        let original_symbols = workspace.document(&path).unwrap().symbols().as_ptr();

        workspace.set_cfg_flags(["second".to_string(), "first".to_string()]);

        assert_eq!(
            workspace.document(&path).unwrap().symbols().as_ptr(),
            original_symbols
        );
    }

    #[test]
    fn active_package_declarations_follow_flags_and_unsaved_exports() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main.hk");
        let child = root.path().join("extra.hk");
        fs::write(
            root.path().join("Husk.toml"),
            "schema_version=1\n[package]\nname='demo'\nversion='0.1.0'\nentry='main.hk'\n",
        )
        .unwrap();
        fs::write(
            &main,
            "#[cfg(test)] mod extra; #[cfg(test)] fn run()->i32 { extra::answer(1) }",
        )
        .unwrap();
        fs::write(&child, "pub fn old() {} ").unwrap();
        let mut workspace = Workspace::open(root.path(), SemanticProfile::Native).unwrap();
        assert!(workspace.package_diagnostics().is_empty());
        assert!(workspace.symbol_named("old").is_none());
        assert!(workspace.symbol_named("run").is_none());
        workspace.set_cfg_flags(["test".into()]);
        assert!(workspace.symbol_named("run").is_some());
        assert!(workspace.symbol_named("old").is_some());
        assert!(!workspace.document(&main).unwrap().diagnostics().is_empty());
        workspace
            .update(
                &child,
                0,
                "pub fn answer(arg:i32)->i32 { let value=arg; value }",
            )
            .unwrap();
        workspace.refresh_disk().unwrap();
        assert!(workspace.document(&main).unwrap().diagnostics().is_empty());
        let (doc, parameter) = workspace.symbol_named("arg").unwrap();
        assert!(workspace.validate_rename(doc, parameter, "café").is_err());
        let (doc, local) = workspace.symbol_named("value").unwrap();
        assert!(workspace.validate_rename(doc, local, "café").is_ok());
        workspace.set_cfg_flags([]);
        assert!(workspace.symbol_named("answer").is_none());
        workspace.set_cfg_flags(["test".into()]);
        workspace.close(&child).unwrap();
        assert!(workspace.symbol_named("answer").is_none());
        assert!(!workspace.document(&main).unwrap().diagnostics().is_empty());
    }

    #[test]
    fn completions_prioritize_local_symbols_and_preserve_name_order() {
        let root = tempfile::tempdir().expect("create fixture directory");
        let local = root.path().join("main.hk");
        let other = root.path().join("other.hk");
        fs::write(&local, "fn z_local() {}\nfn b_local() {}\n")
            .expect("write local source fixture");
        fs::write(&other, "fn a_workspace() {}\nfn y_workspace() {}\n")
            .expect("write workspace source fixture");
        let workspace =
            Workspace::open(root.path(), SemanticProfile::Native).expect("open workspace");

        let names = workspace
            .completions(&local, "")
            .into_iter()
            .map(|symbol| symbol.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, ["b_local", "z_local", "a_workspace", "y_workspace"]);
        assert_eq!(workspace.completions(&local, "z_")[0].name, "z_local");
    }

    #[test]
    fn disk_refresh_preserves_external_module_declarations() {
        let root = tempfile::tempdir().expect("create fixture directory");
        let path = root.path().join("main.hk");
        fs::write(&path, "fn main() { demo::answer(); }\n").expect("write source fixture");
        let mut workspace =
            Workspace::open(root.path(), SemanticProfile::Native).expect("open workspace");
        let module = ModuleDescriptor::new(
            "demo",
            Version::new(1, 0, 0),
            vec![
                FunctionDescriptor::new("answer", Vec::new(), TypeDescriptor::Unit)
                    .expect("create function descriptor"),
            ],
            Vec::new(),
        )
        .expect("create module descriptor");
        workspace
            .set_external_modules(vec![module])
            .expect("register external module");
        workspace.refresh_disk().expect("refresh disk state");

        let document = workspace.document(&path).expect("fixture is indexed");
        assert!(
            document
                .diagnostics()
                .iter()
                .all(|diagnostic| !diagnostic.message.contains("demo")),
            "{:?}",
            document
                .diagnostics()
                .iter()
                .map(|diagnostic| &diagnostic.message)
                .collect::<Vec<_>>()
        );
    }
}
