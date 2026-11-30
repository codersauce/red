//! Language semantics and declarations for a workspace embedded in a host.
use super::*;

#[derive(Debug, Clone, Copy)]
pub struct LanguageHost {
    /// Resolve a profile for a Husk manifest or loose script. Return None for a standalone source.
    pub select: fn(&Path) -> anyhow::Result<Option<SemanticProfile>>,
    pub declarations: fn(SemanticProfile) -> &'static str,
}

type Selection = Result<Option<SemanticProfile>, String>;

pub(super) fn parse_declaration(source: &str) -> anyhow::Result<File> {
    let parsed = husk_parser::parse_str(source);
    if !parsed.errors.is_empty() {
        let messages = parsed
            .errors
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        anyhow::bail!("trusted Husk declaration did not parse: {messages}");
    }
    parsed
        .file
        .context("trusted Husk declaration produced no syntax")
}

pub(super) struct Environment {
    host: LanguageHost,
    explicit: Option<SemanticProfile>,
    package: Option<Selection>,
    loose: SemanticProfile,
    registered: HashSet<PathBuf>,
    scripts: BTreeMap<PathBuf, Selection>,
    script_declarations: usize,
    native: Vec<File>,
    legacy: Vec<File>,
}

impl Environment {
    pub fn new(
        host: LanguageHost,
        root: &Path,
        explicit: Option<SemanticProfile>,
        loose: SemanticProfile,
        registered: Vec<PathBuf>,
    ) -> anyhow::Result<Self> {
        let mut env = Self {
            host,
            explicit,
            loose,
            registered: registered
                .into_iter()
                .filter_map(|p| p.canonicalize().ok())
                .collect(),
            package: None,
            scripts: BTreeMap::new(),
            script_declarations: 1,
            native: vec![parse_declaration((host.declarations)(
                SemanticProfile::Native,
            ))?],
            legacy: vec![parse_declaration((host.declarations)(
                SemanticProfile::LegacyJavaScript,
            ))?],
        };
        env.refresh(root);
        Ok(env)
    }
    pub fn override_profile(&mut self, profile: SemanticProfile) -> bool {
        self.explicit.replace(profile) != Some(profile)
    }
    pub fn refresh(&mut self, root: &Path) {
        self.scripts.clear();
        self.package = discover_manifest(root).ok().map(|path| self.select(&path));
    }
    fn select(&self, path: &Path) -> Selection {
        let profile = (self.host.select)(path).map_err(|e| format!("{e:#}"))?;
        Ok(profile.or_else(|| {
            self.registered
                .contains(path)
                .then_some(SemanticProfile::LegacyJavaScript)
        }))
    }

    pub fn set_declarations(&mut self, pkg: &[File], trusted: &[File], external: &[File]) {
        for files in [&mut self.native, &mut self.legacy] {
            files.truncate(1);
            files.extend_from_slice(trusted);
            self.script_declarations = files.len();
            files.extend_from_slice(pkg);
            files.extend_from_slice(external);
        }
    }
    pub fn package_profile(&self) -> Option<SemanticProfile> {
        self.explicit.or_else(|| {
            self.package.as_ref().map(|s| {
                s.as_ref()
                    .ok()
                    .copied()
                    .flatten()
                    .unwrap_or(SemanticProfile::Native)
            })
        })
    }
    fn script(&mut self, path: &Path) -> Selection {
        if let Some(profile) = self.scripts.get(path) {
            return profile.clone();
        }
        let profile = self.select(path);
        self.scripts.insert(path.to_owned(), profile.clone());
        profile
    }
}

impl Document {
    pub(super) fn analyze_in(
        &mut self,
        default: SemanticProfile,
        flags: &HashSet<String>,
        decls: &[File],
        env: Option<&mut Environment>,
        member: bool,
        inactive: bool,
    ) {
        let Some(env) = env else {
            if inactive {
                self.clear_analysis();
            } else {
                self.analyze(default, flags, decls);
            }
            return;
        };
        let script = env.script(&self.path);
        let own_manifest = matches!(script, Ok(Some(_)));
        let package = member && !own_manifest;
        if package && inactive {
            self.clear_analysis();
            return;
        }
        let selected = if package {
            env.package.as_ref().unwrap_or(&script)
        } else {
            &script
        };
        let fallback = if package {
            SemanticProfile::Native
        } else {
            env.loose
        };
        let profile = env
            .explicit
            .or(selected.as_ref().ok().copied().flatten())
            .unwrap_or(fallback);
        let files = match profile {
            SemanticProfile::Native => &env.native,
            SemanticProfile::LegacyJavaScript => &env.legacy,
        };
        let decls = if package {
            files.as_slice()
        } else {
            &files[..env.script_declarations]
        };
        self.analyze(profile, flags, decls);
        if let Err(message) = selected {
            self.diagnostics.push(AnalysisDiagnostic {
                code: "HUSK-HOST".into(),
                message: message.to_owned(),
                span: 0..0,
                severity: DiagnosticSeverity::Error,
                source: "husk-host",
            });
        }
    }
}
