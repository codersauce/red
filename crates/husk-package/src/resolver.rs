//! Source graph traversal shared by filesystem packages and bundled source maps.

use super::{
    PackageError, PackageLimits, SourceModule, display_module, read_bounded, reject_symlink,
};
use husk_ast::{ItemKind, SetFilePath};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) enum ModuleFiles<'a> {
    Disk(&'a mut dyn FnMut(&Path)),
    Embedded(BTreeMap<PathBuf, Arc<str>>),
}

impl ModuleFiles<'_> {
    fn contains(&mut self, path: &Path) -> bool {
        match self {
            Self::Disk(observe) => {
                observe(path);
                path.is_file()
            }
            Self::Embedded(sources) => sources.contains_key(path),
        }
    }
}

pub(super) struct ModuleResolver<'a> {
    files: ModuleFiles<'a>,
    source_root: PathBuf,
    limits: PackageLimits,
    modules: BTreeMap<Vec<String>, SourceModule>,
    canonical_owners: HashMap<PathBuf, Vec<String>>,
    stack: Vec<(Vec<String>, PathBuf)>,
}

impl<'a> ModuleResolver<'a> {
    pub(super) fn new(files: ModuleFiles<'a>, source_root: PathBuf, limits: PackageLimits) -> Self {
        Self {
            files,
            source_root,
            limits,
            modules: BTreeMap::new(),
            canonical_owners: HashMap::new(),
            stack: Vec::new(),
        }
    }

    fn read_source(
        &self,
        source_path: &Path,
        module_path: &[String],
    ) -> Result<(PathBuf, Arc<str>), PackageError> {
        if let ModuleFiles::Embedded(sources) = &self.files {
            let canonical_path = source_path.to_owned();
            if self.modules.contains_key(module_path) {
                let module = display_module(module_path);
                return Err(PackageError::DuplicateModuleFile {
                    path: canonical_path,
                    first: module.clone(),
                    second: module,
                });
            }
            let source = sources
                .get(source_path)
                .cloned()
                .ok_or_else(|| PackageError::NotFile(canonical_path.clone()))?;
            let source_bytes = u64::try_from(source.len()).unwrap_or(u64::MAX);
            if source_bytes > self.limits.max_source_bytes {
                return Err(PackageError::TooLarge {
                    path: canonical_path,
                    actual: source_bytes,
                    maximum: self.limits.max_source_bytes,
                });
            }
            return Ok((canonical_path, source));
        }
        let canonical = source_path
            .canonicalize()
            .map_err(|source| PackageError::Io {
                path: source_path.to_owned(),
                source,
            })?;
        if !canonical.starts_with(&self.source_root) {
            return Err(PackageError::PathEscapesRoot(canonical));
        }
        if let Some(index) = self
            .stack
            .iter()
            .position(|(_, active)| active == &canonical)
        {
            let mut cycle = self.stack[index..]
                .iter()
                .map(|(path, _)| display_module(path))
                .collect::<Vec<_>>();
            cycle.push(display_module(module_path));
            return Err(PackageError::ModuleCycle(cycle));
        }
        if let Some(first) = self.canonical_owners.get(&canonical) {
            return Err(PackageError::DuplicateModuleFile {
                path: canonical,
                first: display_module(first),
                second: display_module(module_path),
            });
        }
        reject_symlink(source_path)?;
        let bytes = read_bounded(&canonical, self.limits.max_source_bytes)?;
        let source = String::from_utf8(bytes).map_err(|error| PackageError::InvalidSource {
            path: canonical.clone(),
            message: error.to_string(),
        })?;
        Ok((canonical, Arc::from(source)))
    }

    pub(super) fn resolve(
        &mut self,
        module_path: Vec<String>,
        source_path: PathBuf,
    ) -> Result<(), PackageError> {
        if self.modules.len() >= self.limits.max_modules {
            return Err(PackageError::TooManyModules {
                maximum: self.limits.max_modules,
            });
        }
        let (canonical, source) = self.read_source(&source_path, &module_path)?;
        let parsed = husk_parser::parse_str(&source);
        if !parsed.errors.is_empty() {
            return Err(PackageError::Parse {
                path: canonical,
                errors: parsed
                    .errors
                    .into_iter()
                    .map(|error| {
                        format!(
                            "{} at {}..{}",
                            error.message, error.span.range.start, error.span.range.end
                        )
                    })
                    .collect(),
            });
        }
        let mut syntax = parsed.file.expect("parser returns a file");
        let display_path = canonical
            .strip_prefix(&self.source_root)
            .unwrap_or(&canonical)
            .to_path_buf();
        let ast_path = Arc::<str>::from(display_path.to_string_lossy().as_ref());
        for item in &mut syntax.items {
            item.set_file_path(Arc::clone(&ast_path));
        }
        let child_names = syntax
            .items
            .iter()
            .filter_map(|item| match &item.kind {
                ItemKind::Mod { name } => Some(name.name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();

        self.canonical_owners
            .insert(canonical.clone(), module_path.clone());
        self.stack.push((module_path.clone(), canonical.clone()));
        self.modules.insert(
            module_path.clone(),
            SourceModule {
                module_path: module_path.clone(),
                canonical_path: canonical.clone(),
                display_path,
                source,
                syntax,
            },
        );

        let child_base = module_child_base(&canonical, module_path.is_empty());
        for child_name in child_names {
            let flat = child_base.join(format!("{child_name}.hk"));
            let nested = child_base.join(&child_name).join("mod.hk");
            let flat_exists = self.files.contains(&flat);
            let nested_exists = self.files.contains(&nested);
            let selected = match (flat_exists, nested_exists) {
                (true, false) => flat,
                (false, true) => nested,
                (true, true) => {
                    return Err(PackageError::AmbiguousModule {
                        module: child_name,
                        flat,
                        nested,
                    });
                }
                (false, false) => {
                    return Err(PackageError::MissingModule {
                        module: child_name,
                        flat,
                        nested,
                    });
                }
            };
            let mut child_path = module_path.clone();
            child_path.push(child_name);
            self.resolve(child_path, selected)?;
        }
        self.stack.pop();
        Ok(())
    }

    pub(super) fn finish(self) -> Vec<SourceModule> {
        self.modules.into_values().collect()
    }
}

fn module_child_base(path: &Path, root: bool) -> PathBuf {
    let parent = path.parent().expect("source file has a parent");
    if root || path.file_name().and_then(|name| name.to_str()) == Some("mod.hk") {
        parent.to_path_buf()
    } else {
        parent.join(path.file_stem().expect("source file has a stem"))
    }
}
