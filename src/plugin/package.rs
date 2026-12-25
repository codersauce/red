//! External plugin package manifests, installation records, and lifecycle operations.
//!
//! Packages live in isolated directories below Red's configuration directory. An
//! installation record may point at a local development checkout, a GitHub repository,
//! or an immutable curated-catalog bundle. Updates are staged and validated before an
//! atomic directory swap so a failed install never replaces a working plugin.

use crate::grammar::host_target;
pub use crate::plugin_contract::catalog::PluginId;
use crate::plugin_contract::catalog::{
    valid_identifier, validate_relative_path, validate_release_url, validate_repository,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Read as _},
    path::{Component, Path, PathBuf},
    process::Stdio,
};

use crate::publication::{self, Publication};
use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use husk::{PackageLimits, ResolvedPackage};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt as _, process::Command};

use crate::{config::LanguageConfig, grammar::GrammarTrustStore};

use super::{
    catalog::{
        is_legacy_python_pack, validate_catalog_url, CatalogArtifact, CatalogPackage,
        PluginCatalog, DEFAULT_PLUGIN_CATALOG_URL,
    },
    registry::{
        host_api_requirement_is_supported, host_api_requirement_requires_at_least,
        SUPPORTED_HOST_API_VERSIONS,
    },
    Runtime,
};

/// File name of the Red-specific package manifest.
pub use crate::assets::plugin_manifest::PLUGIN_MANIFEST_FILE;
/// File name of Red's installation record inside an installed package directory.
pub const INSTALL_RECORD_FILE: &str = ".red-install.json";
/// Current external plugin manifest schema.
pub const PLUGIN_MANIFEST_SCHEMA: u32 = 1;
const MAX_PACKAGE_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
const MAX_PACKAGE_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PACKAGE_ARCHIVE_FILES: usize = 1024;
use crate::grammar::MAX_NATIVE_GRAMMAR_BYTES;
const MAX_EXECUTABLE_ARTIFACT_BYTES: usize = 128 * 1024 * 1024;
const COMMAND_SCOPE_API_VERSION: &str = "0.7.0";
const COMMAND_ARGUMENTS_API_VERSION: &str = "0.11.0";
const INDENTATION_API_VERSION: &str = "0.12.0";
const RPC_PLUGIN_API_VERSION: &str = "0.19.0";
const RPC_ARTIFACT_API_VERSION: &str = RPC_PLUGIN_API_VERSION;

/// External plugin package manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginPackageManifest {
    #[serde(default = "default_manifest_schema")]
    pub schema_version: u32,
    pub plugin: PluginManifestSection,
    #[serde(default)]
    pub activation: PluginActivation,
    #[serde(default)]
    pub keymaps: BTreeMap<String, BTreeMap<String, String>>,
    pub companion: Option<PluginCompanionManifest>,
    /// Standalone JSON-RPC process declaration.
    pub rpc: Option<PluginRpcManifest>,
    /// Reusable language definitions contributed without requiring a Husk entrypoint.
    #[serde(default)]
    pub languages: BTreeMap<String, LanguageConfig>,
    #[serde(default)]
    pub migration: PluginMigration,
}

/// Declarative imports from fields written by a formerly bundled plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMigration {
    /// Old top-level session field mapped to the plugin's private storage key.
    #[serde(default)]
    pub legacy_session_fields: BTreeMap<String, String>,
}

/// Identity and host compatibility for one plugin package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifestSection {
    /// Husk semantics for validation, execution and language tools.
    #[serde(
        default,
        with = "super::metadata::profile",
        skip_serializing_if = "super::metadata::profile::is_legacy"
    )]
    pub semantic_profile: husk::SemanticProfile,
    pub id: PluginId,
    pub name: String,
    pub version: Version,
    pub red_api: VersionReq,
    pub husk_manifest: Option<PathBuf>,
    pub entry: Option<PathBuf>,
    pub description: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
}

/// Lazy activation declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginActivation {
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
}

/// Native companion declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCompanionManifest {
    /// Package-relative development or bundled executable.
    pub command: Option<PathBuf>,
    /// Platform-specific development or bundled executable overrides.
    #[serde(default)]
    pub commands: BTreeMap<String, PathBuf>,
    /// Release artifacts keyed by Rust target triple.
    #[serde(default)]
    pub artifacts: BTreeMap<String, PluginExecutableArtifact>,
}

/// One downloadable native plugin executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginExecutableArtifact {
    pub url: String,
    pub sha256: String,
}

/// Backward-compatible name for companion artifact declarations.
pub type PluginCompanionArtifact = PluginExecutableArtifact;

/// Standalone JSON-RPC process declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRpcManifest {
    /// Package-relative executable path or a bare command resolved through `PATH`.
    pub command: Option<String>,
    /// Platform-specific development or bundled executable overrides.
    #[serde(default)]
    pub commands: BTreeMap<String, String>,
    /// Release artifacts keyed by Rust target triple.
    #[serde(default)]
    pub artifacts: BTreeMap<String, PluginExecutableArtifact>,
    /// Arguments passed directly to the process without a shell.
    #[serde(default)]
    pub args: Vec<String>,
}

/// Origin retained so an installed package can be updated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum PluginInstallSource {
    Path {
        path: PathBuf,
    },
    GitHub {
        repository: String,
        requested_version: Option<String>,
    },
    Catalog {
        catalog_url: String,
        package: PluginId,
        version: Version,
        resolved_commit: String,
        artifact_url: String,
        artifact_sha256: String,
    },
}

impl PluginInstallSource {
    fn is_legacy_python_pack(&self, id: &PluginId) -> bool {
        matches!(self, Self::Catalog { catalog_url, package, .. }
            if package == id && is_legacy_python_pack(catalog_url, package))
    }
}

/// Crash-safe record associated with an installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginInstallRecord {
    pub schema_version: u32,
    pub id: PluginId,
    pub version: Version,
    pub enabled: bool,
    pub source: PluginInstallSource,
    pub package_root: PathBuf,
    pub installed_at_ms: u64,
}

/// Installed plugin information shown by CLI and editor management surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledPlugin {
    pub id: PluginId,
    pub name: String,
    pub version: Version,
    pub enabled: bool,
    pub compatible: bool,
    pub has_companion: bool,
    pub has_husk: bool,
    pub has_lua: bool,
    pub has_rpc: bool,
    /// Whether the package contributes one or more language definitions.
    pub has_languages: bool,
    pub has_native_grammars: bool,
    pub languages: Vec<String>,
    pub source: PluginInstallSource,
    pub package_root: PathBuf,
}

/// Manifest and root from one validated, enabled and compatible installation.
pub struct ActivePackage {
    pub source: PluginInstallSource,
    pub root: PathBuf,
    pub manifest: PluginPackageManifest,
}

type Installation = (InstalledPlugin, PluginPackageManifest);

/// An installation that can't be used, because a part of it is missing or can't be read.
#[derive(Debug)]
pub struct DamagedPackage {
    /// Name of the package's folder, which is its id in an intact installation.
    pub name: String,
    pub error: anyhow::Error,
}

/// External package lifecycle authority for one Red configuration root.
#[derive(Debug, Clone)]
pub struct PluginPackageManager {
    config_dir: PathBuf,
}

impl InstalledPlugin {
    pub(crate) fn is_legacy_python_pack(&self) -> bool {
        self.source.is_legacy_python_pack(&self.id)
    }

    pub(crate) fn restart_required(&self) -> bool {
        self.has_lua || self.has_husk || self.has_rpc || self.has_companion
    }

    /// Human-readable package modalities for management surfaces.
    #[must_use]
    pub fn modality_label(&self) -> String {
        let mut modalities = Vec::with_capacity(4);
        if self.has_lua {
            modalities.push("Lua");
        }
        if self.has_husk {
            modalities.push("Husk");
        }
        if self.has_rpc {
            modalities.push("JSON-RPC");
        }
        if self.has_companion {
            modalities.push("Companion");
        }
        if self.has_languages {
            modalities.push("Language");
        }
        modalities.join(" + ")
    }
}

pub(super) fn external_plugin_package(
    plugin: &str,
    observe: &mut dyn FnMut(&Path),
) -> anyhow::Result<Option<(std::path::PathBuf, PluginPackageManifest)>> {
    let found = find_entry_manifest(plugin, observe, crate::assets::plugin_manifest::read)?;
    if let Some((root, package)) = &found {
        package.validate_observing(root, observe)?;
    }
    Ok(found)
}

pub(super) fn find_entry_manifest(
    plugin: &str,
    observe: &mut dyn FnMut(&Path),
    read: fn(&Path) -> Result<String>,
) -> anyhow::Result<Option<(std::path::PathBuf, PluginPackageManifest)>> {
    if crate::assets::is_bundled_plugin_specifier(plugin) {
        return Ok(None);
    }
    let path = Path::new(plugin);
    let Some(file) = crate::assets::plugin_manifest::find_with(path, observe, read)? else {
        return Ok(None);
    };
    let manifest: PluginPackageManifest = toml::from_str(&file.source)
        .with_context(|| format!("failed to parse plugin manifest {}", file.path.display()))?;
    if let Some(script) = file.script {
        manifest.validate_script(&script)?;
    }
    Ok(Some((file.path.parent().unwrap().to_owned(), manifest)))
}

impl PluginPackageManifest {
    /// Loads, parses, and validates a package manifest.
    pub fn load(package_root: &Path) -> Result<Self> {
        Self::load_observing(package_root, &mut |_| {})
    }

    /// Load a local directory package or a single-file package with its sibling manifest.
    fn local(source: &Path) -> Result<(PathBuf, Self)> {
        if source.is_dir() {
            return Ok((source.to_owned(), Self::load(source)?));
        }
        anyhow::ensure!(
            source.extension().is_some_and(|ext| ext == "hk"),
            "expected a plugin directory or a .hk script"
        );
        let root = source.parent().context("script has no parent")?;
        let (_, manifest) = external_plugin_package(&source.to_string_lossy(), &mut |_| {})?
            .context("missing plugin manifest")?;
        manifest.validate_script(source)?;
        anyhow::ensure!(
            crate::assets::script_manifest(source).is_file(),
            "missing single-file manifest for {}",
            source.display()
        );
        Ok((root.to_owned(), manifest))
    }

    pub(super) fn validate_script(&self, source: &Path) -> Result<()> {
        anyhow::ensure!(
            self.plugin.husk_manifest.is_none()
                && self.plugin.entry.as_deref() == source.file_name().map(Path::new)
                && self.rpc.is_none()
                && self.companion.is_none()
                && self.languages.is_empty(),
            "single-file plugin manifest must only target its adjacent script {}",
            source.display()
        );
        Ok(())
    }

    pub(super) fn load_observing(
        package_root: &Path,
        observe: &mut dyn FnMut(&Path),
    ) -> Result<Self> {
        let manifest = Self::parse(&package_root.join(PLUGIN_MANIFEST_FILE))?;
        if let Some(entry) = manifest.script_entry(package_root) {
            crate::assets::plugin_manifest::find(&entry, observe)?;
        }
        manifest.validate_observing(package_root, observe)?;
        Ok(manifest)
    }

    fn parse(path: &Path) -> Result<Self> {
        let source = crate::assets::plugin_manifest::read(path)?;
        let manifest: Self = toml::from_str(&source)
            .with_context(|| format!("failed to parse plugin manifest {}", path.display()))?;
        Ok(manifest)
    }

    /// Ensures paths remain within the package and the declared host API is supported.
    pub fn validate(&self, package_root: &Path) -> Result<()> {
        self.validate_observing(package_root, &mut |_| {})
    }

    fn validate_observing(
        &self,
        package_root: &Path,
        observe: &mut dyn FnMut(&Path),
    ) -> Result<()> {
        anyhow::ensure!(
            self.schema_version == PLUGIN_MANIFEST_SCHEMA,
            "unsupported plugin manifest schema {}",
            self.schema_version
        );
        anyhow::ensure!(!self.plugin.name.trim().is_empty(), "plugin name is empty");
        anyhow::ensure!(
            self.plugin.husk_manifest.is_some()
                || self.plugin.entry.is_some()
                || self.companion.is_some()
                || self.rpc.is_some()
                || !self.languages.is_empty(),
            "plugin package must declare a Lua or Husk entrypoint, JSON-RPC process, native companion, or language"
        );
        anyhow::ensure!(
            host_api_requirement_is_supported(&self.plugin.red_api)?,
            "plugin requires Red host API `{}`, but this release supports {}",
            self.plugin.red_api,
            SUPPORTED_HOST_API_VERSIONS.join(", ")
        );
        self.validate_rpc(package_root, observe)?;
        if self.uses_lua() {
            anyhow::ensure!(
                self.plugin.husk_manifest.is_none(),
                "choose one script entrypoint"
            );
            anyhow::ensure!(
                host_api_requirement_requires_at_least(&self.plugin.red_api, "0.23.0")?,
                "Lua packages require red_api = \"^0.23.0\" or later"
            );
        }

        for relative in self
            .plugin
            .husk_manifest
            .iter()
            .chain(self.plugin.entry.iter())
            .chain(
                self.companion
                    .iter()
                    .filter_map(|companion| companion.command.as_ref()),
            )
            .chain(
                self.companion
                    .iter()
                    .flat_map(|companion| companion.commands.values()),
            )
        {
            validate_relative_path(relative, "plugin")?;
            let target = package_root.join(relative);
            observe(&target);
            anyhow::ensure!(
                target.is_file(),
                "plugin package file does not exist: {}",
                target.display()
            );
        }
        let features = self.command_features(package_root, observe);
        if features.arguments {
            anyhow::ensure!(host_api_requirement_requires_at_least(
                &self.plugin.red_api, COMMAND_ARGUMENTS_API_VERSION)?,
                "plugin uses command arguments introduced in Red host API {COMMAND_ARGUMENTS_API_VERSION}, but manifest range `{}` includes an older supported API; declare `red_api = \"^{COMMAND_ARGUMENTS_API_VERSION}\"` or later",
                self.plugin.red_api);
        }
        if features.scope {
            anyhow::ensure!(
                host_api_requirement_requires_at_least(
                    &self.plugin.red_api,
                    COMMAND_SCOPE_API_VERSION
                )?,
                "plugin uses command scope introduced in Red host API {COMMAND_SCOPE_API_VERSION}, but manifest range `{}` includes an older supported API; declare `red_api = \"^{COMMAND_SCOPE_API_VERSION}\"` or later",
                self.plugin.red_api
            );
        }
        for (target, artifact) in self
            .companion
            .iter()
            .flat_map(|companion| &companion.artifacts)
        {
            validate_executable_artifact("companion", target, artifact)?;
        }
        for (field, storage_key) in &self.migration.legacy_session_fields {
            anyhow::ensure!(
                !field.trim().is_empty() && !storage_key.trim().is_empty(),
                "legacy session migration keys cannot be empty"
            );
        }
        for (id, language) in &self.languages {
            anyhow::ensure!(
                valid_identifier(id),
                "invalid package language identifier `{id}`"
            );
            let Some(grammar) = &language.grammar else {
                continue;
            };
            if !grammar.indents.is_empty() {
                anyhow::ensure!(
                    host_api_requirement_requires_at_least(
                        &self.plugin.red_api,
                        INDENTATION_API_VERSION
                    )?,
                    "indentation queries require red_api = \"^{INDENTATION_API_VERSION}\" or later"
                );
            }
            for relative in grammar
                .path
                .iter()
                .chain(grammar.highlights.iter())
                .chain(grammar.textobjects.iter())
                .chain(grammar.indents.iter())
                .chain(grammar.injections.iter())
            {
                validate_package_file(package_root, relative, observe)?;
            }
            for (target, artifact) in &grammar.targets {
                anyhow::ensure!(
                    !target.trim().is_empty(),
                    "language grammar target is empty"
                );
                anyhow::ensure!(
                    artifact.path.is_some() != artifact.url.is_some(),
                    "language `{id}` grammar target `{target}` must have exactly one path or URL"
                );
                if let Some(path) = &artifact.path {
                    validate_package_file(package_root, path, observe)?;
                }
                if let Some(url) = &artifact.url {
                    validate_release_url(url, "language grammar")?;
                    let digest = artifact.sha256.as_deref().unwrap_or_default();
                    anyhow::ensure!(
                        crate::download::valid_sha256(digest),
                        "language `{id}` grammar target `{target}` has an invalid SHA-256 digest"
                    );
                }
            }
        }
        validate_keymaps(&self.keymaps)?;
        Ok(())
    }

    fn validate_rpc(&self, package_root: &Path, observe: &mut dyn FnMut(&Path)) -> Result<()> {
        let Some(rpc) = &self.rpc else {
            return Ok(());
        };
        anyhow::ensure!(
            self.plugin.husk_manifest.is_none() && self.plugin.entry.is_none(),
            "JSON-RPC plugins cannot also declare a Husk entrypoint"
        );
        anyhow::ensure!(
            self.companion.is_none(),
            "JSON-RPC plugins cannot also declare a native companion"
        );
        anyhow::ensure!(
            host_api_requirement_requires_at_least(&self.plugin.red_api, RPC_PLUGIN_API_VERSION)?,
            "JSON-RPC plugins require red_api = \"^{RPC_PLUGIN_API_VERSION}\" or later"
        );
        validate_rpc_executables(&self.plugin.red_api, package_root, rpc, observe)
    }

    fn command_features(
        &self,
        package_root: &Path,
        observe: &mut dyn FnMut(&Path),
    ) -> super::api::CommandFeatures {
        use super::api::CommandFeatures;
        let mut features = CommandFeatures::default();
        let Some(entry) = self.husk_entry(package_root) else {
            return features;
        };
        let flags = Default::default();
        let selected = self.plugin.semantic_profile.executable_flags(&flags);
        if super::source::is_husk_package(&entry) {
            if let Ok(package) =
                ResolvedPackage::open_observing(entry, PackageLimits::default(), observe)
            {
                let selection = package.select_sources(selected);
                for module in &package.modules {
                    if let Some(file) = selection.get(&module.module_path) {
                        features.include(file);
                    }
                }
            }
        } else if let Ok(source) = fs::read_to_string(entry) {
            if let Some(file) = husk_parser::parse_str(&source).file {
                features.include(&file.configured(selected));
            }
        }
        features
    }

    /// Returns the absolute Husk source or package manifest used by the registry.
    #[must_use]
    pub fn husk_entry(&self, package_root: &Path) -> Option<PathBuf> {
        self.script_entry(package_root).filter(|_| !self.uses_lua())
    }

    pub fn uses_lua(&self) -> bool {
        self.plugin
            .entry
            .as_ref()
            .is_some_and(super::runtime::lua::is_entry)
    }

    /// Resolves the package's embedded script, including legacy Husk manifests.
    pub fn script_entry(&self, package_root: &Path) -> Option<PathBuf> {
        self.plugin
            .husk_manifest
            .as_ref()
            .or(self.plugin.entry.as_ref())
            .map(|relative| package_root.join(relative))
    }

    /// Resolves the native companion executable for the running host.
    #[must_use]
    pub fn companion_command(&self, package_root: &Path) -> Option<PathBuf> {
        self.companion.as_ref().and_then(|companion| {
            companion
                .commands
                .get(host_target())
                .or(companion.command.as_ref())
                .map(|relative| package_root.join(relative))
                .or_else(|| {
                    let downloaded = package_root
                        .join(".red")
                        .join("bin")
                        .join(companion_binary_name());
                    downloaded.is_file().then_some(downloaded)
                })
        })
    }

    /// Resolves the standalone RPC executable for the running host.
    #[must_use]
    pub fn rpc_command(&self, package_root: &Path) -> Option<PathBuf> {
        let rpc = self.rpc.as_ref()?;
        if let Some(command) = rpc.commands.get(host_target()).or(rpc.command.as_ref()) {
            return Some(resolve_rpc_command(package_root, command));
        }
        rpc.artifacts.get(host_target()).and_then(|_| {
            let downloaded = package_root
                .join(".red")
                .join("bin")
                .join(rpc_binary_name());
            downloaded.is_file().then_some(downloaded)
        })
    }

    /// Resolves one language grammar for the running host without loading native code.
    #[must_use]
    pub fn grammar_path(
        &self,
        package_root: &Path,
        id: &str,
        language: &LanguageConfig,
    ) -> Option<PathBuf> {
        let grammar = language.grammar.as_ref()?;
        if let Some(path) = &grammar.path {
            return Some(package_root.join(path));
        }
        let artifact = grammar.targets.get(host_target())?;
        artifact
            .path
            .as_ref()
            .map(|path| package_root.join(path))
            .or_else(|| {
                artifact.url.as_ref().map(|_| {
                    package_root
                        .join(".red")
                        .join("grammars")
                        .join(host_target())
                        .join(grammar_filename(id))
                })
            })
    }
}

struct PreparedInstallation {
    local_root: Option<PathBuf>,
    manifest: PluginPackageManifest,
    stage: tempfile::TempDir,
    source: PluginInstallSource,
    grammars: Vec<StagedArtifact>,
    digests: Option<BTreeMap<String, String>>,
}

impl PreparedInstallation {
    // Local downloads have not replaced the previous files yet. Snapshot the
    // staged bytes and compare the final paths again during atomic approval.
    fn capture_digests(&mut self) -> Result<&BTreeMap<String, String>> {
        if self.digests.is_none() {
            let root = self
                .local_root
                .as_deref()
                .unwrap_or_else(|| self.stage.path());
            let mut digests = BTreeMap::new();
            for (id, path) in package_grammar_paths(&self.manifest, root) {
                let staged = self.grammars.iter().find(|g| g.destination == path);
                let digest = GrammarTrustStore::path_digest(
                    staged.map_or(path.as_path(), |g| g.file.as_ref()),
                )?;
                if let Some(expected) = self.manifest.languages[&id]
                    .grammar
                    .as_ref()
                    .filter(|grammar| grammar.path.is_none())
                    .and_then(|grammar| grammar.targets.get(host_target()))
                    .and_then(|target| target.sha256.as_ref())
                {
                    anyhow::ensure!(
                        digest.eq_ignore_ascii_case(expected),
                        "grammar checksum mismatch for `{id}`"
                    );
                }
                digests.insert(id, digest);
            }
            self.digests = Some(digests);
        }
        Ok(self.digests.as_ref().expect("captured digests"))
    }
}

/// How a command-line install treats a package's native grammars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Grant,
    Skip,
    Ask,
}

/// A staged install or update. Dropping it discards the pending download.
pub struct PackageReview {
    prepared: PreparedInstallation,
    previous: Option<PluginInstallRecord>,
    pub grammar_count: usize,
    pub changed: bool,
    pub preserve_unapproved: bool,
}

impl PackageReview {
    pub fn title(&self) -> String {
        let package = &self.prepared.manifest.plugin;
        format!("{} v{}", package.id, package.version)
    }

    pub fn source(&self) -> String {
        match &self.prepared.source {
            PluginInstallSource::Path { path } => path.display().to_string(),
            PluginInstallSource::GitHub {
                repository,
                requested_version,
            } => {
                format!(
                    "{}@{}",
                    repository,
                    requested_version.as_deref().unwrap_or("HEAD")
                )
            }
            PluginInstallSource::Catalog { catalog_url, .. } => catalog_url.clone(),
        }
    }

    pub fn is_update(&self) -> bool {
        self.previous.is_some()
    }

    /// Red's own catalog is reviewed, so its packs need no question. An earlier
    /// refusal stands until the user approves explicitly.
    pub fn approval(&self, approve: bool, skip: bool) -> Approval {
        let official = matches!(&self.prepared.source,
            PluginInstallSource::Catalog { catalog_url, .. }
                if catalog_url == DEFAULT_PLUGIN_CATALOG_URL);
        let already_approved = self.is_update() && !self.changed;
        if self.grammar_count == 0 || skip {
            Approval::Skip
        } else if approve {
            Approval::Grant
        } else if self.preserve_unapproved {
            Approval::Skip
        } else if official || already_approved {
            Approval::Grant
        } else {
            Approval::Ask
        }
    }

    /// Languages whose grammar runs native code.
    pub fn grammar_languages(&self) -> Vec<String> {
        self.prepared
            .digests
            .iter()
            .flat_map(|digests| digests.keys().cloned())
            .collect()
    }

    pub fn approval_notice(&self) -> String {
        let count = self.grammar_count;
        let suffix = if count == 1 { "" } else { "s" };
        let changed = if self.changed { "updated " } else { "" };
        format!("Approve {count} {changed}grammar{suffix}. Native code runs inside Red.")
    }
}

impl PluginPackageManager {
    /// Creates a manager rooted at Red's platform configuration directory.
    #[must_use]
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
        }
    }

    /// Directory containing isolated installed package records.
    #[must_use]
    pub fn packages_dir(&self) -> PathBuf {
        self.config_dir.join("plugins")
    }

    /// Durable, namespaced storage owned by one plugin.
    #[must_use]
    pub fn data_dir(&self, id: &PluginId) -> PathBuf {
        self.config_dir.join("plugin-data").join(id.as_str())
    }

    fn record(&self, id: &PluginId) -> Result<Option<PluginInstallRecord>> {
        let dir = self.packages_dir().join(id.as_str());
        if !dir.try_exists()? {
            return Ok(None);
        }
        anyhow::ensure!(
            fs::symlink_metadata(&dir)?.is_dir(),
            "plugin installation must be a regular directory"
        );
        read_record(&dir)
    }

    fn require_record(&self, id: &PluginId) -> Result<PluginInstallRecord> {
        self.record(id)?
            .ok_or_else(|| anyhow::anyhow!("plugin `{id}` is not installed"))
    }

    /// Installs a local development checkout without copying its source.
    pub async fn install_path(&self, source: &Path) -> Result<InstalledPlugin> {
        self.install_path_with_trust(source, false).await
    }

    /// Installs a local package, optionally approving its current native grammar bytes.
    pub async fn install_path_with_trust(
        &self,
        source: &Path,
        trust_native_grammars: bool,
    ) -> Result<InstalledPlugin> {
        let prepared = self.prepare_path(source).await?;
        self.activate(prepared, trust_native_grammars, None)
    }

    async fn prepare_path(&self, source: &Path) -> Result<PreparedInstallation> {
        let source = source
            .canonicalize()
            .with_context(|| format!("failed to resolve plugin path {}", source.display()))?;
        let (root, manifest) = PluginPackageManifest::local(&source)?;
        let stage = self.staging_dir()?;
        self.validate_local_destination(&root, &manifest.plugin.id)?;
        validate_script_package(&manifest, &root).await?;
        let grammars = self.prepare_language_artifacts(&manifest, &root).await?;
        Ok(PreparedInstallation {
            local_root: Some(root),
            manifest,
            stage,
            source: PluginInstallSource::Path { path: source },
            grammars,
            digests: None,
        })
    }

    /// Installs a package directly from a GitHub repository.
    pub async fn install_github(
        &self,
        repository: &str,
        requested_version: Option<&str>,
    ) -> Result<InstalledPlugin> {
        self.install_github_with_trust(repository, requested_version, false)
            .await
    }

    /// Installs a GitHub package and optionally approves verified native grammars.
    pub async fn install_github_with_trust(
        &self,
        repository: &str,
        requested_version: Option<&str>,
        trust_native_grammars: bool,
    ) -> Result<InstalledPlugin> {
        let prepared = self.prepare_github(repository, requested_version).await?;
        self.activate(prepared, trust_native_grammars, None)
    }

    async fn prepare_github(
        &self,
        repository: &str,
        requested_version: Option<&str>,
    ) -> Result<PreparedInstallation> {
        validate_repository(repository, "GitHub plugin source")?;
        let stage = self.staging_dir()?;
        let staging = stage.path();

        let mut command = Command::new("git");
        command
            .kill_on_drop(true)
            .args(["clone", "--depth", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if let Some(version) = requested_version {
            command.args(["--branch", version]);
        }
        command
            .arg(format!("https://github.com/{repository}.git"))
            .arg(staging);
        let output = command
            .output()
            .await
            .context("failed to launch git for plugin install")?;
        anyhow::ensure!(
            output.status.success(),
            "git clone failed: {}",
            bounded_stderr(&output.stderr)
        );

        let manifest = PluginPackageManifest::load(staging)?;
        validate_script_package(&manifest, staging).await?;
        self.install_companion_artifact(&manifest, staging).await?;
        self.install_rpc_artifact(&manifest, staging).await?;
        let grammars = self.prepare_language_artifacts(&manifest, staging).await?;
        Ok(PreparedInstallation {
            local_root: None,
            manifest,
            stage,
            source: PluginInstallSource::GitHub {
                repository: repository.to_string(),
                requested_version: requested_version.map(str::to_string),
            },
            grammars,
            digests: None,
        })
    }

    /// Installs the current compatible release of one curated catalog package.
    pub async fn install_catalog(
        &self,
        catalog_url: &str,
        id: &PluginId,
        trust_native_grammars: bool,
    ) -> Result<InstalledPlugin> {
        let prepared = self.prepare_catalog(catalog_url, id).await?;
        self.activate(prepared, trust_native_grammars, None)
    }

    async fn prepare_catalog(
        &self,
        catalog_url: &str,
        id: &PluginId,
    ) -> Result<PreparedInstallation> {
        ensure_external_pack(catalog_url, id)?;
        let catalog = PluginCatalog::fetch(catalog_url).await?;
        let package = catalog.installable(id, host_target())?;
        self.prepare_catalog_package(catalog_url, package).await
    }

    /// Installs one already-resolved catalog entry after revalidating its release bundle.
    pub async fn install_catalog_package(
        &self,
        catalog_url: &str,
        package: &CatalogPackage,
        trust_native_grammars: bool,
    ) -> Result<InstalledPlugin> {
        ensure_external_pack(catalog_url, &package.id)?;
        let prepared = self.prepare_catalog_package(catalog_url, package).await?;
        self.activate(prepared, trust_native_grammars, None)
    }

    async fn prepare_catalog_package(
        &self,
        catalog_url: &str,
        package: &CatalogPackage,
    ) -> Result<PreparedInstallation> {
        validate_catalog_url(catalog_url)?;
        package.validate()?;
        anyhow::ensure!(
            host_api_requirement_is_supported(&package.red_api)?,
            "language pack `{}` requires Red API `{}`, but this release supports {}",
            package.id,
            package.red_api,
            SUPPORTED_HOST_API_VERSIONS.join(", ")
        );
        let artifact = package.artifact(host_target()).ok_or_else(|| {
            anyhow::anyhow!(
                "language pack `{}` has no release for `{}`",
                package.id,
                host_target()
            )
        })?;
        let bytes = download_catalog_artifact(artifact).await?;
        self.prepare_catalog_archive(catalog_url, package, artifact, &bytes)
            .await
    }

    #[cfg(test)]
    async fn install_catalog_archive(
        &self,
        catalog_url: &str,
        package: &CatalogPackage,
        artifact: &CatalogArtifact,
        bytes: &[u8],
        trust_native_grammars: bool,
    ) -> Result<InstalledPlugin> {
        let prepared = self
            .prepare_catalog_archive(catalog_url, package, artifact, bytes)
            .await?;
        self.activate(prepared, trust_native_grammars, None)
    }

    async fn prepare_catalog_archive(
        &self,
        catalog_url: &str,
        package: &CatalogPackage,
        artifact: &CatalogArtifact,
        bytes: &[u8],
    ) -> Result<PreparedInstallation> {
        verify_catalog_artifact_bytes(artifact, bytes)?;
        let stage = self.staging_dir()?;
        let staging = stage.path();
        extract_catalog_archive(bytes, staging)?;
        let manifest = PluginPackageManifest::load(staging)?;
        validate_catalog_manifest(package, artifact, &manifest, staging)?;
        validate_script_package(&manifest, staging).await?;
        let grammars = self.prepare_language_artifacts(&manifest, staging).await?;
        Ok(PreparedInstallation {
            local_root: None,
            manifest,
            stage,
            source: PluginInstallSource::Catalog {
                catalog_url: catalog_url.to_string(),
                package: package.id.clone(),
                version: package.version.clone(),
                resolved_commit: package.resolved_commit.clone(),
                artifact_url: artifact.url.clone(),
                artifact_sha256: artifact.sha256.clone(),
            },
            grammars,
            digests: Some(artifact.grammars.clone()),
        })
    }

    fn validate_local_destination(&self, source: &Path, id: &PluginId) -> Result<()> {
        let destination = self.packages_dir().canonicalize()?.join(id.as_str());
        if let Ok(destination) = destination.canonicalize() {
            anyhow::ensure!(
                !source.starts_with(destination),
                "plugin installation would replace its local source {}",
                source.display()
            );
        }
        Ok(())
    }

    /// Enable state and activation share one claim. Approval is the last
    /// fallible operation, after loading the final installed package.
    fn activate(
        &self,
        mut prepared: PreparedInstallation,
        trust_native_grammars: bool,
        expected: Option<PluginInstallRecord>,
    ) -> Result<InstalledPlugin> {
        if trust_native_grammars {
            prepared.capture_digests()?;
        }
        let PreparedInstallation {
            local_root,
            manifest,
            stage,
            source,
            grammars,
            digests,
        } = prepared;
        let staging = stage.path();
        // Different config roots can install the same local checkout. Hold
        // its target-directory claim until activation or rollback completes.
        let _grammar_claim = match (&source, grammars.first()) {
            (PluginInstallSource::Path { .. }, Some(file)) => Some(publication::Claim::acquire(
                file.destination
                    .parent()
                    .context("grammar artifact has no parent")?,
            )?),
            _ => None,
        };
        let id = &manifest.plugin.id;
        let destination = self.packages_dir().join(id.as_str());
        self.mutate(|tx| {
            let record = self.record(id)?;
            if let Some(mut old) = expected {
                let current = record.as_ref().context("plugin removed during update")?;
                old.enabled = current.enabled;
                anyhow::ensure!(old == *current, "plugin installation changed during update");
            }
            if record.is_none() && destination.try_exists()? {
                anyhow::ensure!(
                    fs::read_dir(&destination)?.next().is_none(),
                    "refusing to replace unmanaged plugin directory {}",
                    destination.display()
                );
            }
            let package_root = if let Some(path) = &local_root {
                self.validate_local_destination(path, id)?;
                for grammar in grammars {
                    tx.install_artifact(grammar.file, &grammar.destination)?;
                }
                path.clone()
            } else {
                for grammar in grammars {
                    grammar.publish()?;
                }
                destination.clone()
            };
            let record = PluginInstallRecord {
                schema_version: 1,
                id: id.clone(),
                version: manifest.plugin.version.clone(),
                enabled: record.as_ref().is_none_or(|r| r.enabled),
                source,
                package_root,
                installed_at_ms: now_ms()
                    .max(record.map_or(0, |r| r.installed_at_ms.saturating_add(1))),
            };
            write_record(staging, &record)?;
            tx.replace_directory(staging, &destination)?;
            let (plugin, current) = self.require_package(id)?;
            anyhow::ensure!(
                current == manifest,
                "plugin manifest changed during installation"
            );
            if trust_native_grammars {
                self.approve_exact(
                    &plugin,
                    &current,
                    digests.as_ref().expect("captured digests"),
                )?;
            }
            Ok(plugin)
        })
    }

    fn mutate<T>(&self, apply: impl FnOnce(&mut Publication) -> Result<T>) -> Result<T> {
        publication::transaction(&self.packages_dir(), apply)
    }

    /// Lists installed packages in stable identifier order.
    pub fn list(&self) -> Result<Vec<InstalledPlugin>> {
        Ok(self
            .inventory()?
            .into_iter()
            .map(|(plugin, _)| plugin)
            .collect())
    }

    /// Lists the installations that every other listing leaves out, in name order.
    pub fn damaged(&self) -> Result<Vec<DamagedPackage>> {
        Ok(self.scan()?.1)
    }

    /// Snapshots current manifests in identifier order for one configuration pass.
    pub fn active_packages(&self) -> Result<Vec<ActivePackage>> {
        Ok(self.active_and_damaged_packages()?.0)
    }

    /// Also returns the packages that the configuration has to do without.
    pub(crate) fn active_and_damaged_packages(
        &self,
    ) -> Result<(Vec<ActivePackage>, Vec<DamagedPackage>)> {
        let (mut packages, damaged) = self.scan()?;
        packages.retain(|(plugin, _)| plugin.enabled && plugin.compatible);
        // A legacy formatter must never claim the Python slot ahead of a custom pack.
        let custom_python = packages.iter().any(|(plugin, manifest)| {
            manifest.languages.contains_key("python") && !plugin.is_legacy_python_pack()
        });
        let active = packages
            .into_iter()
            .filter(|(plugin, manifest)| {
                !plugin.is_legacy_python_pack()
                    || (!custom_python
                        && manifest
                            .languages
                            .get("python")
                            .is_some_and(|python| python.formatter.is_some()))
            })
            .map(|(plugin, manifest)| ActivePackage {
                root: plugin.package_root,
                source: plugin.source,
                manifest,
            })
            .collect();
        Ok((active, damaged))
    }

    pub(crate) fn inventory(&self) -> Result<Vec<Installation>> {
        Ok(self.scan()?.0)
    }

    /// Reads every installation. A damaged one must not take the others away.
    fn scan(&self) -> Result<(Vec<Installation>, Vec<DamagedPackage>)> {
        let mut plugins = Vec::new();
        let mut damaged = Vec::new();
        let directory = self.packages_dir();
        if !directory.is_dir() {
            return Ok((plugins, damaged));
        }
        for entry in fs::read_dir(&directory)
            .with_context(|| format!("failed to list {}", directory.display()))?
        {
            let entry = entry?;
            if !entry.file_type()?.is_dir()
                || [".red-stage-", ".red-backup-", ".package-backup-"]
                    .iter()
                    .any(|prefix| entry.file_name().to_string_lossy().starts_with(prefix))
            {
                continue;
            }
            let installed = read_record(&entry.path()).and_then(|record| {
                record
                    .map(|record| installed_from_record(record, &self.config_dir))
                    .transpose()
            });
            match installed {
                Ok(installed) => plugins.extend(installed),
                Err(error) => damaged.push(DamagedPackage {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    error,
                }),
            }
        }
        plugins.sort_by(|(left, _), (right, _)| left.id.cmp(&right.id));
        damaged.sort_by(|left, right| left.name.cmp(&right.name));
        Ok((plugins, damaged))
    }

    /// Returns the script entrypoint of each enabled package.
    ///
    /// This only reads manifests and installation records. It never launches a
    /// companion, accesses Git, or performs a network request.
    pub fn enabled_script_plugins(&self) -> Result<Vec<(PluginId, PathBuf)>> {
        Ok(self
            .active_packages()?
            .into_iter()
            .filter_map(|ActivePackage { root, manifest, .. }| {
                manifest
                    .script_entry(&root)
                    .map(|entry| (manifest.plugin.id, entry))
            })
            .collect())
    }

    /// Resolves manifest-declared legacy session fields into private plugin storage.
    ///
    /// Unknown fields remain in the session snapshot as well, so a missing or
    /// disabled package never destroys migration data.
    pub fn legacy_session_imports(
        &self,
        legacy: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<(PluginId, String, serde_json::Value)>> {
        let mut imports = Vec::new();
        for ActivePackage { manifest, .. } in self.active_packages()? {
            for (field, storage_key) in &manifest.migration.legacy_session_fields {
                if let Some(value) = legacy.get(field) {
                    imports.push((
                        manifest.plugin.id.clone(),
                        storage_key.clone(),
                        value.clone(),
                    ));
                }
            }
        }
        Ok(imports)
    }

    /// Returns one installed package.
    pub fn installed(&self, id: &PluginId) -> Result<Option<InstalledPlugin>> {
        Ok(self.installed_with_manifest(id)?.map(|(plugin, _)| plugin))
    }

    pub(super) fn require_package(
        &self,
        id: &PluginId,
    ) -> Result<(InstalledPlugin, PluginPackageManifest)> {
        self.installed_with_manifest(id)?
            .ok_or_else(|| anyhow::anyhow!("plugin `{id}` is not installed"))
    }

    fn installed_with_manifest(
        &self,
        id: &PluginId,
    ) -> Result<Option<(InstalledPlugin, PluginPackageManifest)>> {
        self.record(id)?
            .map(|record| installed_from_record(record, &self.config_dir))
            .transpose()
    }

    /// Enables or disables an installed package without deleting its state.
    pub fn set_enabled(&self, id: &PluginId, enabled: bool) -> Result<()> {
        self.mutate(|_| {
            let install_dir = self.packages_dir().join(id.as_str());
            let mut record = self.require_record(id)?;
            record.enabled = enabled;
            write_record(&install_dir, &record)
        })
    }

    /// Explicitly approves every current native grammar shipped by one installed package.
    pub fn trust_package_grammars(&self, id: &PluginId) -> Result<()> {
        self.mutate(|_| {
            let (installed, manifest) = self.require_package(id)?;
            self.approve_package_grammars(&manifest, &installed.package_root)
        })
    }

    /// Returns the current native grammar digests keyed by package language id.
    pub fn package_grammar_digests(&self, id: &PluginId) -> Result<BTreeMap<String, String>> {
        let (installed, manifest) = self.require_package(id)?;
        let paths = package_grammar_paths(&manifest, &installed.package_root);
        paths
            .into_iter()
            .map(|(language, path)| {
                GrammarTrustStore::path_digest(&path)
                    .with_context(|| {
                        format!("failed to inspect native grammar `{language}` for plugin `{id}`")
                    })
                    .map(|digest| (language, digest))
            })
            .collect()
    }

    /// Approves only the exact installed grammar set and digests the user confirmed.
    pub fn trust_package_grammars_exact(
        &self,
        id: &PluginId,
        expected_digests: &BTreeMap<String, String>,
    ) -> Result<()> {
        self.mutate(|_| {
            let (installed, manifest) = self.require_package(id)?;
            self.approve_exact(&installed, &manifest, expected_digests)
        })
    }

    fn approve_exact(
        &self,
        installed: &InstalledPlugin,
        manifest: &PluginPackageManifest,
        expected_digests: &BTreeMap<String, String>,
    ) -> Result<()> {
        let id = &installed.id;
        let paths = package_grammar_paths(manifest, &installed.package_root);
        let current_languages = paths.keys().cloned().collect::<BTreeSet<_>>();
        let confirmed_languages = expected_digests.keys().cloned().collect::<BTreeSet<_>>();
        anyhow::ensure!(
            current_languages == confirmed_languages,
            "native grammar set for plugin `{id}` changed since confirmation"
        );
        let exact_paths = paths
            .into_iter()
            .map(|(language, path)| {
                let digest = expected_digests
                    .get(&language)
                    .expect("confirmed grammar language was checked")
                    .clone();
                (path, digest)
            })
            .collect::<Vec<_>>();
        GrammarTrustStore::new(&self.config_dir).trust_paths_exact(&exact_paths)
    }

    /// Updates an installed package from its retained source.
    pub async fn update(&self, id: &PluginId) -> Result<InstalledPlugin> {
        self.update_with_trust(id, false).await
    }

    /// Updates a package, optionally approving the new bytes of its native grammars.
    pub async fn update_with_trust(
        &self,
        id: &PluginId,
        trust_native_grammars: bool,
    ) -> Result<InstalledPlugin> {
        let old = self.require_record(id)?;
        let prepared = self.prepare_update(&old).await?;
        self.activate(prepared, trust_native_grammars, Some(old))
    }

    async fn prepare_update(&self, old: &PluginInstallRecord) -> Result<PreparedInstallation> {
        match &old.source {
            PluginInstallSource::Path { path } => self.prepare_path(path).await,
            PluginInstallSource::GitHub {
                repository,
                requested_version,
            } => {
                self.prepare_github(repository, requested_version.as_deref())
                    .await
            }
            PluginInstallSource::Catalog {
                catalog_url,
                package,
                ..
            } => self.prepare_catalog(catalog_url, package).await,
        }
    }

    pub async fn review_path(&self, path: &Path) -> Result<PackageReview> {
        self.review(self.prepare_path(path).await?, None)
    }

    pub async fn review_github(
        &self,
        repository: &str,
        version: Option<&str>,
    ) -> Result<PackageReview> {
        self.review(self.prepare_github(repository, version).await?, None)
    }

    pub async fn review_catalog(&self, url: &str, id: &PluginId) -> Result<PackageReview> {
        self.review(self.prepare_catalog(url, id).await?, None)
    }

    pub async fn review_update(&self, id: &PluginId) -> Result<PackageReview> {
        let old = self.require_record(id)?;
        self.review(self.prepare_update(&old).await?, Some(old))
    }

    fn review(
        &self,
        mut prepared: PreparedInstallation,
        previous: Option<PluginInstallRecord>,
    ) -> Result<PackageReview> {
        let digests = prepared.capture_digests()?;
        let grammar_count = digests.len();
        let mut changed = false;
        let mut preserve_unapproved = false;
        if let Some(old) = &previous {
            let (_, manifest) = self.require_package(&old.id)?;
            let store = GrammarTrustStore::new(&self.config_dir);
            let paths = package_grammar_paths(&manifest, &old.package_root);
            changed = !paths.keys().eq(digests.keys());
            for (id, path) in paths {
                if let Some(approved) = store.last_approval(&path)? {
                    if !digests
                        .get(&id)
                        .is_some_and(|next| approved.eq_ignore_ascii_case(next))
                    {
                        changed = true;
                    }
                } else {
                    preserve_unapproved = true;
                }
            }
        }
        Ok(PackageReview {
            prepared,
            previous,
            grammar_count,
            changed,
            preserve_unapproved,
        })
    }

    pub fn activate_review(&self, review: PackageReview, trust: bool) -> Result<InstalledPlugin> {
        self.activate(review.prepared, trust, review.previous)
    }

    /// Updates every enabled installed package.
    pub async fn update_all(&self) -> Vec<(PluginId, Result<InstalledPlugin>)> {
        self.update_all_with_trust(false).await
    }

    /// Skip superseded official packages for both forms of bulk update.
    pub async fn update_all_with_trust(
        &self,
        trust_native_grammars: bool,
    ) -> Vec<(PluginId, Result<InstalledPlugin>)> {
        let plugins = match self.list() {
            Ok(plugins) => plugins,
            Err(error) => {
                return vec![(
                    PluginId::parse("registry").expect("static plugin id is valid"),
                    Err(error),
                )]
            }
        };
        let mut results = Vec::with_capacity(plugins.len());
        for plugin in plugins
            .into_iter()
            .filter(|plugin| plugin.enabled && !plugin.is_legacy_python_pack())
        {
            let id = plugin.id;
            let result = self.update_with_trust(&id, trust_native_grammars).await;
            results.push((id, result));
        }
        results
    }

    /// Removes an installation. Namespaced plugin data and RPC storage survive unless `purge` is true.
    pub fn remove(&self, id: &PluginId, purge: bool) -> Result<()> {
        self.mutate(|tx| {
            let install = self.packages_dir().join(id.as_str());
            match self.record(id) {
                Ok(record) => anyhow::ensure!(record.is_some(), "plugin `{id}` is not installed"),
                // A damaged installation is what the user wants to get rid of.
                Err(_) if fs::symlink_metadata(&install).is_ok_and(|dir| dir.is_dir()) => {}
                Err(error) => return Err(error),
            }
            tx.retire_directory(&install)?;
            if purge {
                tx.retire_directory(&self.data_dir(id))?;
                crate::preferences::PreferencesStore::purge_plugin_storage_at(
                    &self.config_dir.join("preferences.json"),
                    id.as_str(),
                )?;
            }
            Ok(())
        })
    }

    async fn install_companion_artifact(
        &self,
        manifest: &PluginPackageManifest,
        package_root: &Path,
    ) -> Result<()> {
        let Some(companion) = &manifest.companion else {
            return Ok(());
        };
        if companion.command.is_some() || companion.commands.contains_key(host_target()) {
            return Ok(());
        }
        let target = host_target();
        let Some(artifact) = companion.artifacts.get(target) else {
            anyhow::bail!("plugin has no native companion for `{target}`");
        };
        install_executable_artifact(artifact, package_root, companion_binary_name(), "companion")
            .await
    }

    async fn install_rpc_artifact(
        &self,
        manifest: &PluginPackageManifest,
        package_root: &Path,
    ) -> Result<()> {
        let Some(rpc) = &manifest.rpc else {
            return Ok(());
        };
        if rpc.command.is_some() || rpc.commands.contains_key(host_target()) {
            return Ok(());
        }
        let target = host_target();
        let Some(artifact) = rpc.artifacts.get(target) else {
            anyhow::bail!("plugin has no JSON-RPC executable for `{target}`");
        };
        install_executable_artifact(artifact, package_root, rpc_binary_name(), "RPC").await
    }

    async fn prepare_language_artifacts(
        &self,
        manifest: &PluginPackageManifest,
        package_root: &Path,
    ) -> Result<Vec<StagedArtifact>> {
        let mut prepared = Vec::new();
        for (id, language) in &manifest.languages {
            let Some(grammar) = &language.grammar else {
                continue;
            };
            let Some(artifact) = grammar.targets.get(host_target()) else {
                continue;
            };
            let Some(url) = &artifact.url else {
                continue;
            };
            let kind = format!("grammar for `{id}`");
            let bytes =
                download_artifact(url, MAX_NATIVE_GRAMMAR_BYTES, &kind, "native grammar").await?;
            verify_checksum(
                &bytes,
                artifact.sha256.as_deref().unwrap_or_default(),
                &format!("grammar checksum mismatch for `{id}`"),
            )?;
            let directory = artifact_directory(package_root, &[".red", "grammars", host_target()])?;
            let filename = grammar_filename(id);
            let path = directory.join(&filename);
            prepared.push(StagedArtifact::write(path, &bytes, false).await?);
        }
        Ok(prepared)
    }

    fn approve_package_grammars(
        &self,
        manifest: &PluginPackageManifest,
        package_root: &Path,
    ) -> Result<()> {
        let trust = GrammarTrustStore::new(&self.config_dir);
        let paths = package_grammar_paths(manifest, package_root)
            .into_values()
            .collect::<Vec<_>>();
        trust.trust_paths(&paths)
    }

    fn staging_dir(&self) -> Result<tempfile::TempDir> {
        let packages = self.packages_dir();
        fs::create_dir_all(&packages)?;
        tempfile::Builder::new()
            .prefix(".red-stage-")
            .tempdir_in(&packages)
            .with_context(|| format!("create staging directory in {}", packages.display()))
    }
}

fn package_grammar_paths(
    manifest: &PluginPackageManifest,
    package_root: &Path,
) -> BTreeMap<String, PathBuf> {
    manifest
        .languages
        .iter()
        .filter(|(_, language)| {
            language
                .grammar
                .as_ref()
                .is_some_and(|grammar| grammar.builtin.is_none())
        })
        .filter_map(|(id, language)| {
            manifest
                .grammar_path(package_root, id, language)
                .map(|path| (id.clone(), path))
        })
        .collect()
}

async fn validate_script_package(
    manifest: &PluginPackageManifest,
    package_root: &Path,
) -> Result<()> {
    if manifest.uses_lua() {
        let entry = manifest.script_entry(package_root).unwrap();
        let plugin = super::runtime::lua::Plugin::prepare(
            manifest.plugin.id.as_str(),
            &entry.to_string_lossy(),
            &super::runtime::lua::read_entry(&entry)?,
        )?;
        plugin.validate_manifest(manifest)?;
        plugin.validate_sources()?;
        return Ok(());
    }
    let Some(entry) = manifest.husk_entry(package_root) else {
        return Ok(());
    };
    if manifest.plugin.husk_manifest.is_some() {
        anyhow::ensure!(
            super::source::is_husk_package(&entry),
            "package manifest must be named `{}`",
            husk::MANIFEST_FILE
        );
    } else if !super::source::is_husk_package(&entry) {
        validate_package_file(package_root, entry.strip_prefix(package_root)?, &mut |_| {})?;
    }
    Runtime::new()
        .load_entry(
            manifest.plugin.id.as_str(),
            &entry,
            manifest.plugin.semantic_profile,
            &mut Default::default(),
        )
        .await
        .with_context(|| format!("failed to compile Husk package {}", entry.display()))
}

fn default_manifest_schema() -> u32 {
    PLUGIN_MANIFEST_SCHEMA
}

fn validate_keymaps(keymaps: &BTreeMap<String, BTreeMap<String, String>>) -> Result<()> {
    const SUPPORTED_MODES: [&str; 6] = [
        "normal",
        "insert",
        "command",
        "visual",
        "visual_line",
        "visual_block",
    ];

    for (mode, bindings) in keymaps {
        anyhow::ensure!(
            SUPPORTED_MODES.contains(&mode.as_str()),
            "plugin keymap uses unsupported mode `{mode}`"
        );

        let mut sequences: Vec<(&str, Vec<&str>)> = Vec::with_capacity(bindings.len());
        for (sequence, command) in bindings {
            anyhow::ensure!(
                !command.trim().is_empty(),
                "plugin keymap command for `{sequence}` in mode `{mode}` is empty"
            );
            let keys = sequence.split_whitespace().collect::<Vec<_>>();
            anyhow::ensure!(
                !keys.is_empty(),
                "plugin keymap sequence in mode `{mode}` is empty"
            );

            for (existing_sequence, existing_keys) in &sequences {
                anyhow::ensure!(
                    keys != *existing_keys,
                    "plugin keymap sequences `{existing_sequence}` and `{sequence}` normalize to the same keys in mode `{mode}`"
                );
                anyhow::ensure!(
                    !keys.starts_with(existing_keys) && !existing_keys.starts_with(&keys),
                    "plugin keymap prefix conflict in mode `{mode}`: `{existing_sequence}` and `{sequence}` cannot both be declared"
                );
            }
            sequences.push((sequence, keys));
        }
    }
    Ok(())
}

fn is_bare_command_name(command: &str) -> bool {
    if command.contains('/') || command.contains('\\') {
        return false;
    }
    let mut components = Path::new(command).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn validate_rpc_command(
    package_root: &Path,
    command: &str,
    observe: &mut dyn FnMut(&Path),
) -> Result<()> {
    anyhow::ensure!(!command.trim().is_empty(), "RPC command is empty");
    if !is_bare_command_name(command) {
        validate_package_file(package_root, Path::new(command), observe)?;
    }
    Ok(())
}

fn validate_rpc_executables(
    red_api: &VersionReq,
    package_root: &Path,
    rpc: &PluginRpcManifest,
    observe: &mut dyn FnMut(&Path),
) -> Result<()> {
    anyhow::ensure!(
        rpc.command.is_some() || !rpc.commands.is_empty() || !rpc.artifacts.is_empty(),
        "RPC process must declare a command or release artifact"
    );
    if !rpc.commands.is_empty() || !rpc.artifacts.is_empty() {
        anyhow::ensure!(
            host_api_requirement_requires_at_least(red_api, RPC_ARTIFACT_API_VERSION)?,
            "target-specific RPC executables require red_api = \"^{RPC_ARTIFACT_API_VERSION}\" or later"
        );
    }
    if let Some(command) = &rpc.command {
        validate_rpc_command(package_root, command, observe)?;
    }
    for (target, command) in &rpc.commands {
        anyhow::ensure!(!target.trim().is_empty(), "RPC command target is empty");
        validate_rpc_command(package_root, command, observe)?;
    }
    for (target, artifact) in &rpc.artifacts {
        validate_executable_artifact("RPC", target, artifact)?;
    }
    Ok(())
}

fn resolve_rpc_command(package_root: &Path, command: &str) -> PathBuf {
    if is_bare_command_name(command) {
        PathBuf::from(command)
    } else {
        package_root.join(command)
    }
}

fn validate_executable_artifact(
    kind: &str,
    target: &str,
    artifact: &PluginExecutableArtifact,
) -> Result<()> {
    anyhow::ensure!(!target.trim().is_empty(), "{kind} target is empty");
    validate_release_url(&artifact.url, kind)?;
    anyhow::ensure!(
        crate::download::valid_sha256(&artifact.sha256),
        "{kind} artifact for `{target}` has an invalid SHA-256 digest"
    );
    Ok(())
}

fn validate_package_file(
    package_root: &Path,
    relative: &Path,
    observe: &mut dyn FnMut(&Path),
) -> Result<()> {
    validate_relative_path(relative, "plugin")?;
    let path = package_root.join(relative);
    observe(&path);
    anyhow::ensure!(
        path.is_file(),
        "plugin package file does not exist: {}",
        path.display()
    );
    let canonical_root = package_root.canonicalize()?;
    let canonical_path = path.canonicalize()?;
    anyhow::ensure!(
        canonical_path.starts_with(canonical_root),
        "plugin package file escapes its package: {}",
        path.display()
    );
    Ok(())
}

fn grammar_filename(id: &str) -> String {
    let extension = if cfg!(target_os = "windows") {
        "dll"
    } else if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    format!("{id}.{extension}")
}

fn artifact_directory(root: &Path, components: &[&str]) -> Result<PathBuf> {
    let mut directory = root.to_path_buf();
    for part in components {
        directory.push(part);
        publication::ensure_directory(&directory)?;
    }
    Ok(directory)
}

struct StagedArtifact {
    file: tempfile::TempPath,
    destination: PathBuf,
}

impl StagedArtifact {
    async fn write(destination: PathBuf, bytes: &[u8], executable: bool) -> Result<Self> {
        let directory = destination
            .parent()
            .context("artifact path has no parent")?;
        let temporary = tempfile::NamedTempFile::new_in(directory)?;
        let mut file = tokio::fs::File::from_std(temporary.reopen()?);
        file.write_all(bytes).await?;
        if executable {
            set_executable(temporary.path())?;
        }
        file.sync_all().await?;
        drop(file);
        Ok(Self {
            destination,
            file: temporary.into_temp_path(),
        })
    }

    fn publish(self) -> Result<()> {
        self.file
            .persist(&self.destination)
            .map_err(|e| e.error)
            .with_context(|| format!("publish artifact {}", self.destination.display()))
    }
}

/// Retire the official pack's grammar before checking for files that the
/// built-in language no longer uses. Leave the installation on disk intact.
fn legacy_python_manifest(root: &Path, config_dir: &Path) -> Result<PluginPackageManifest> {
    let mut manifest = PluginPackageManifest::parse(&root.join(PLUGIN_MANIFEST_FILE))?;
    if let Some(python) = manifest.languages.get_mut("python") {
        let old = std::mem::take(python);
        // An unapproved pack was quarantined as a whole. Only carry over Black
        // if those exact grammar bytes were approved, without ever loading them.
        if let Some(path) = old.grammar.and_then(|grammar| grammar.path) {
            if old.formatter.is_some()
                && validate_package_file(root, &path, &mut |_| {}).is_ok()
                && GrammarTrustStore::new(config_dir)
                    .is_approved(&root.join(path))
                    .unwrap_or(false)
            {
                python.formatter = old.formatter;
            }
        }
    }
    manifest.validate(root)?;
    Ok(manifest)
}

fn installed_from_record(
    record: PluginInstallRecord,
    config_dir: &Path,
) -> Result<(InstalledPlugin, PluginPackageManifest)> {
    let manifest = match &record.source {
        source if source.is_legacy_python_pack(&record.id) => {
            legacy_python_manifest(&record.package_root, config_dir)?
        }
        PluginInstallSource::Path { path } if path != &record.package_root => {
            anyhow::ensure!(
                path.parent() == Some(record.package_root.as_path()),
                "inconsistent local package root"
            );
            PluginPackageManifest::local(path)?.1
        }
        _ => PluginPackageManifest::load(&record.package_root)?,
    };
    anyhow::ensure!(
        manifest.plugin.id == record.id,
        "install record id does not match plugin manifest"
    );
    let has_lua = manifest.uses_lua();
    let has_husk = manifest.husk_entry(&record.package_root).is_some();
    let languages = manifest.languages.keys().cloned().collect::<Vec<_>>();
    let has_native_grammars = manifest.languages.iter().any(|(id, language)| {
        language
            .grammar
            .as_ref()
            .is_some_and(|grammar| grammar.builtin.is_none())
            && manifest
                .grammar_path(&record.package_root, id, language)
                .is_some()
    });
    let plugin = InstalledPlugin {
        id: record.id,
        name: manifest.plugin.name.clone(),
        version: manifest.plugin.version.clone(),
        enabled: record.enabled,
        compatible: host_api_requirement_is_supported(&manifest.plugin.red_api)?,
        has_companion: manifest.companion.is_some(),
        has_husk,
        has_lua,
        has_rpc: manifest.rpc.is_some(),
        has_languages: !manifest.languages.is_empty(),
        has_native_grammars,
        languages,
        source: record.source,
        package_root: record.package_root,
    };
    Ok((plugin, manifest))
}

async fn install_executable_artifact(
    artifact: &PluginExecutableArtifact,
    package_root: &Path,
    filename: &str,
    kind: &str,
) -> Result<()> {
    let bytes = download_executable_artifact(artifact, kind).await?;
    let path = artifact_directory(package_root, &[".red", "bin"])?.join(filename);
    StagedArtifact::write(path, &bytes, true).await?.publish()
}

async fn download_artifact(
    url: &str,
    maximum: u64,
    kind: &str,
    limit_label: &str,
) -> Result<Vec<u8>> {
    let response = reqwest::get(url)
        .await
        .with_context(|| format!("failed to download {kind} from {url}"))?
        .error_for_status()
        .with_context(|| format!("{kind} download failed for {url}"))?;
    crate::download::bytes(
        response,
        maximum,
        &format!("{limit_label} exceeds the {maximum} byte safety limit"),
    )
    .await
}

fn verify_checksum(bytes: &[u8], expected: &str, message: &str) -> Result<()> {
    let actual = publication::hex_digest(bytes);
    anyhow::ensure!(
        actual.eq_ignore_ascii_case(expected),
        "{message}: expected {expected}, got {actual}"
    );
    Ok(())
}

async fn download_executable_artifact(
    artifact: &PluginExecutableArtifact,
    kind: &str,
) -> Result<Vec<u8>> {
    let bytes = download_artifact(
        &artifact.url,
        MAX_EXECUTABLE_ARTIFACT_BYTES as u64,
        kind,
        "plugin executable",
    )
    .await?;
    verify_checksum(
        &bytes,
        &artifact.sha256,
        &format!("{kind} checksum mismatch"),
    )?;
    Ok(bytes)
}

async fn download_catalog_artifact(artifact: &CatalogArtifact) -> Result<Vec<u8>> {
    anyhow::ensure!(
        artifact.size <= MAX_PACKAGE_ARCHIVE_BYTES as u64,
        "catalog package archive exceeds the {MAX_PACKAGE_ARCHIVE_BYTES} byte safety limit"
    );
    download_artifact(
        &artifact.url,
        artifact.size,
        "catalog package",
        "catalog package archive",
    )
    .await
}

fn verify_catalog_artifact_bytes(artifact: &CatalogArtifact, bytes: &[u8]) -> Result<()> {
    anyhow::ensure!(
        bytes.len() as u64 == artifact.size,
        "catalog package size mismatch: expected {}, got {}",
        artifact.size,
        bytes.len()
    );
    verify_checksum(bytes, &artifact.sha256, "catalog package checksum mismatch")
}

fn extract_catalog_archive(bytes: &[u8], destination: &Path) -> Result<()> {
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let mut paths = BTreeSet::new();
    let mut total_size = 0_u64;
    let mut count = 0_usize;
    for entry in archive
        .entries()
        .context("failed to read catalog package archive")?
    {
        let mut entry = entry.context("failed to read catalog package entry")?;
        count = count.saturating_add(1);
        anyhow::ensure!(
            count <= MAX_PACKAGE_ARCHIVE_FILES,
            "catalog package archive exceeds the {MAX_PACKAGE_ARCHIVE_FILES} file safety limit"
        );
        let relative = safe_archive_path(&entry.path()?)?;
        anyhow::ensure!(
            relative != Path::new(INSTALL_RECORD_FILE),
            "catalog package archive contains Red's reserved install record"
        );
        anyhow::ensure!(
            paths.insert(relative.clone()),
            "catalog package archive repeats {}",
            relative.display()
        );
        let target = destination.join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        anyhow::ensure!(
            kind.is_file(),
            "catalog package archive contains unsupported entry {}",
            relative.display()
        );
        let size = entry.header().size()?;
        total_size = total_size.saturating_add(size);
        anyhow::ensure!(
            total_size <= MAX_PACKAGE_UNPACKED_BYTES,
            "catalog package archive exceeds the {MAX_PACKAGE_UNPACKED_BYTES} byte unpacked safety limit"
        );
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&target)
            .with_context(|| {
                format!("failed to create catalog package file {}", target.display())
            })?;
        let copied = std::io::copy(
            &mut entry.by_ref().take(size.saturating_add(1)),
            &mut output,
        )?;
        anyhow::ensure!(
            copied == size,
            "catalog package entry {} has an invalid size",
            relative.display()
        );
        output.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = entry.header().mode()? & 0o777;
            fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
        }
    }
    anyhow::ensure!(
        destination.join(PLUGIN_MANIFEST_FILE).is_file(),
        "catalog package archive has no root {PLUGIN_MANIFEST_FILE}"
    );
    Ok(())
}

fn safe_archive_path(path: &Path) -> Result<PathBuf> {
    let mut safe = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(value) => safe.push(value),
            _ => anyhow::bail!(
                "catalog package archive contains unsafe path {}",
                path.display()
            ),
        }
    }
    anyhow::ensure!(
        !safe.as_os_str().is_empty(),
        "catalog package archive contains an empty path"
    );
    Ok(safe)
}

fn ensure_external_pack(url: &str, id: &PluginId) -> Result<()> {
    anyhow::ensure!(
        !is_legacy_python_pack(url, id),
        "Python is built into Red. No language pack is needed."
    );
    Ok(())
}

fn validate_catalog_manifest(
    package: &CatalogPackage,
    artifact: &CatalogArtifact,
    manifest: &PluginPackageManifest,
    package_root: &Path,
) -> Result<()> {
    anyhow::ensure!(
        manifest.plugin.id == package.id,
        "catalog package id does not match its manifest"
    );
    anyhow::ensure!(
        manifest.plugin.name == package.name,
        "catalog package name does not match its manifest"
    );
    anyhow::ensure!(
        manifest.plugin.version == package.version,
        "catalog package version does not match its manifest"
    );
    anyhow::ensure!(
        manifest.plugin.red_api == package.red_api,
        "catalog package Red API requirement does not match its manifest"
    );
    anyhow::ensure!(
        manifest.plugin.husk_manifest.is_none()
            && manifest.plugin.entry.is_none()
            && manifest.companion.is_none()
            && manifest.rpc.is_none()
            && manifest.activation.events.is_empty()
            && manifest.activation.commands.is_empty()
            && manifest.keymaps.is_empty(),
        "catalog language packs cannot contain executable plugins, activation events, or keymaps"
    );
    let manifest_languages = manifest.languages.keys().cloned().collect::<BTreeSet<_>>();
    let catalog_languages = package.languages.iter().cloned().collect::<BTreeSet<_>>();
    anyhow::ensure!(
        manifest_languages == catalog_languages,
        "catalog language list does not match its manifest"
    );

    let mut actual_grammars = BTreeMap::new();
    for (language_id, language) in &manifest.languages {
        let Some(grammar) = &language.grammar else {
            continue;
        };
        anyhow::ensure!(
            grammar.targets.values().all(|target| target.url.is_none()),
            "catalog package grammars must be bundled instead of downloaded indirectly"
        );
        let Some(path) = manifest.grammar_path(package_root, language_id, language) else {
            continue;
        };
        let digest = GrammarTrustStore::path_digest(&path)
            .with_context(|| format!("failed to inspect catalog grammar {}", path.display()))?;
        actual_grammars.insert(language_id.clone(), digest);
    }
    let grammar_digests_match = actual_grammars.len() == artifact.grammars.len()
        && actual_grammars.iter().all(|(language, actual)| {
            artifact
                .grammars
                .get(language)
                .is_some_and(|expected| actual.eq_ignore_ascii_case(expected))
        });
    anyhow::ensure!(
        grammar_digests_match,
        "catalog grammar digests do not match the package manifest"
    );
    Ok(())
}

fn read_record(directory: &Path) -> Result<Option<PluginInstallRecord>> {
    let path = directory.join(INSTALL_RECORD_FILE);
    let file = match crate::private_storage::open_regular(&path, "plugin installation record") {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => {
            result.with_context(|| format!("failed to read install record {}", path.display()))?
        }
    };
    let record: PluginInstallRecord = serde_json::from_reader(std::io::BufReader::new(file))
        .with_context(|| format!("failed to parse install record {}", path.display()))?;
    anyhow::ensure!(
        record.schema_version == 1,
        "unsupported install record schema"
    );
    anyhow::ensure!(
        directory.file_name() == Some(std::ffi::OsStr::new(record.id.as_str())),
        "install record id does not match plugin directory"
    );
    Ok(Some(record))
}

fn write_record(directory: &Path, record: &PluginInstallRecord) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(record)?;
    crate::private_storage::replace_contents(&directory.join(INSTALL_RECORD_FILE), &bytes)
        .with_context(|| format!("publish install record in {}", directory.display()))
}

fn bounded_stderr(stderr: &[u8]) -> String {
    const LIMIT: usize = 4 * 1024;
    String::from_utf8_lossy(&stderr[..stderr.len().min(LIMIT)])
        .trim()
        .to_string()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

fn companion_binary_name() -> &'static str {
    if cfg!(windows) {
        "companion.exe"
    } else {
        "companion"
    }
}

fn rpc_binary_name() -> &'static str {
    if cfg!(windows) {
        "rpc.exe"
    } else {
        "rpc"
    }
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, language::merge_package_languages, plugin::RED_HOST_API_VERSION};

    fn catalog_package(artifact: CatalogArtifact) -> CatalogPackage {
        CatalogPackage {
            id: PluginId::parse("build-languages").unwrap(),
            name: "Language package".to_string(),
            version: Version::parse("1.0.0").unwrap(),
            red_api: VersionReq::parse(&format!("^{RED_HOST_API_VERSION}")).unwrap(),
            description: "Buildspec syntax support".to_string(),
            repository: "codersauce/red-language-packs".to_string(),
            source_path: PathBuf::from("packs/buildspec"),
            resolved_commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            license: "MIT".to_string(),
            tier: super::super::catalog::CatalogTier::Official,
            languages: vec!["buildspec".to_string()],
            requirements: Vec::new(),
            artifacts: BTreeMap::from([(host_target().to_string(), artifact)]),
        }
    }

    fn catalog_archive() -> (Vec<u8>, CatalogArtifact) {
        use flate2::{write::GzEncoder, Compression};

        let package = tempfile::tempdir().unwrap();
        let grammars = package.path().join("grammars");
        fs::create_dir_all(&grammars).unwrap();
        let grammar = b"catalog grammar bytes";
        fs::write(grammars.join("buildspec.so"), grammar).unwrap();
        fs::write(
            package.path().join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "build-languages"
name = "Language package"
version = "1.0.0"
red_api = "^{RED_HOST_API_VERSION}"

[languages.buildspec]
extensions = ["build"]

[languages.buildspec.grammar]
path = "grammars/buildspec.so"
symbol = "tree_sitter_buildspec"
"#
            ),
        )
        .unwrap();
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(encoder);
        builder
            .append_path_with_name(
                package.path().join(PLUGIN_MANIFEST_FILE),
                PLUGIN_MANIFEST_FILE,
            )
            .unwrap();
        builder
            .append_path_with_name(
                package.path().join("grammars/buildspec.so"),
                "grammars/buildspec.so",
            )
            .unwrap();
        let encoder = builder.into_inner().unwrap();
        let bytes = encoder.finish().unwrap();
        let artifact = CatalogArtifact {
            url: "https://github.com/codersauce/red-language-packs/releases/download/buildspec%2Fv1.0.0/buildspec.tar.gz".to_string(),
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            size: bytes.len() as u64,
            grammars: BTreeMap::from([(
                "buildspec".to_string(),
                format!("{:x}", Sha256::digest(grammar)),
            )]),
        };
        (bytes, artifact)
    }

    fn write_package(root: &Path, id: &str, version: &str) {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "{id}"
name = "Test plugin"
version = "{version}"
red_api = "^{RED_HOST_API_VERSION}"
entry = "src/main.lua"

[activation]
commands = ["Test"]
"#
            ),
        )
        .unwrap();
        fs::write(
            root.join("src/main.lua"),
            r#"require("red").command { name = "Test", run = function() end }"#,
        )
        .unwrap();
    }

    fn write_husk_package(root: &Path, id: &str, version: &str) {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "{id}"
name = "Test plugin"
version = "{version}"
red_api = "^{RED_HOST_API_VERSION}"
husk_manifest = "Husk.toml"

[activation]
commands = ["Test"]
"#
            ),
        )
        .unwrap();
        fs::write(
            root.join("Husk.toml"),
            r#"
schema_version = 1
[package]
name = "test-plugin"
version = "0.1.0"
entry = "src/main.hk"
"#,
        )
        .unwrap();
        fs::write(root.join("src/main.hk"), "pub fn activate() {}").unwrap();
    }

    fn write_language_package(root: &Path, id: &str) {
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "{id}"
name = "Language package"
version = "1.0.0"
red_api = "^{RED_HOST_API_VERSION}"

[languages.buildspec]
extensions = ["build"]
filenames = ["Buildfile"]

[languages.buildspec.grammar]
builtin = "rust"
"#
            ),
        )
        .unwrap();
    }

    fn write_rpc_package(root: &Path, red_api: &str, command: &str) {
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "document-tools"
name = "Document Tools"
version = "1.0.0"
red_api = "{red_api}"

[rpc]
command = {command}
args = ["plugin.py"]

[activation]
commands = ["DocumentTools"]
"#,
                command = toml::Value::String(command.into())
            ),
        )
        .unwrap();
    }

    fn write_rpc_artifact_package(root: &Path, version: &str, red_api: &str) {
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "document-tools"
name = "Document Tools"
version = "{version}"
red_api = "{red_api}"

[rpc]

[rpc.artifacts."{target}"]
url = "https://github.com/example/document-tools/releases/download/v{version}/document-tools"
sha256 = "{sha256}"

[activation]
commands = ["DocumentTools"]
"#,
                target = host_target(),
                sha256 = "0".repeat(64),
            ),
        )
        .unwrap();
    }

    async fn serve_http_once(body: Vec<u8>, content_length: impl Into<Option<u64>>) -> String {
        let content_length = content_length.into();
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await;
            let length = content_length
                .map(|n| format!("Content-Length: {n}\r\n"))
                .unwrap_or_default();
            let headers = format!("HTTP/1.1 200 OK\r\n{length}Connection: close\r\n\r\n");
            let _ = stream.write_all(headers.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        });
        format!("http://{address}/artifact")
    }

    fn write_native_language_package(root: &Path, id: &str, grammar: &[u8]) {
        let grammar_dir = root.join("grammars");
        fs::create_dir_all(&grammar_dir).unwrap();
        fs::write(grammar_dir.join("buildspec.so"), grammar).unwrap();
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "{id}"
name = "Native language package"
version = "1.0.0"
red_api = "^{RED_HOST_API_VERSION}"

[languages.buildspec]
extensions = ["build"]

[languages.buildspec.grammar]
path = "grammars/buildspec.so"
symbol = "tree_sitter_buildspec"
"#
            ),
        )
        .unwrap();
    }

    fn write_oversized_native_language_package(root: &Path, id: &str, version: &str) {
        let grammar_dir = root.join("grammars");
        fs::create_dir_all(&grammar_dir).unwrap();
        fs::File::create(grammar_dir.join("buildspec.so"))
            .unwrap()
            .set_len(64 * 1024 * 1024 + 1)
            .unwrap();
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
schema_version = 1

[plugin]
id = "{id}"
name = "Native language package"
version = "{version}"
red_api = "^{RED_HOST_API_VERSION}"

[languages.buildspec]
extensions = ["build"]

[languages.buildspec.grammar]
path = "grammars/buildspec.so"
symbol = "tree_sitter_buildspec"
"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn package_manifest_accepts_supported_prior_host_api() {
        let package = tempfile::tempdir().unwrap();
        write_husk_package(package.path(), "compatible-package", "1.0.0");
        fs::write(
            package.path().join("src/main.hk"),
            r#"
                pub fn activate() {
                    let metadata = Json { title: "Test" };
                    red::add_command("Test", test, metadata);
                }
                fn test() {}
            "#,
        )
        .unwrap();
        let manifest_path = package.path().join(PLUGIN_MANIFEST_FILE);
        let source = fs::read_to_string(&manifest_path)
            .unwrap()
            .replace(&format!("^{RED_HOST_API_VERSION}"), "^0.6.0");
        fs::write(&manifest_path, source).unwrap();

        let manifest = PluginPackageManifest::load(package.path()).unwrap();

        assert_eq!(
            manifest.plugin.red_api,
            VersionReq::parse("^0.6.0").unwrap()
        );
    }

    #[test]
    fn package_manifest_requires_current_api_for_command_arguments() {
        for (label, source) in [
            (
                "declarative",
                r#"#[red::command(name = "Test", arguments = true)] fn test(command: CommandInvocation) {}"#,
            ),
            (
                "imperative",
                r#"pub fn activate() { red::add_command("Test", test, Json { arguments: true }); } fn test(command: CommandInvocation) {}"#,
            ),
            (
                "variable",
                r#"pub fn activate() { let metadata = Json { arguments: true }; red::add_command("Test", test, metadata); } fn test(command: CommandInvocation) {}"#,
            ),
        ] {
            let package = tempfile::tempdir().unwrap();
            write_husk_package(package.path(), &format!("{label}-arguments"), "1.0.0");
            fs::write(package.path().join("src/main.hk"), source).unwrap();
            PluginPackageManifest::load(package.path()).unwrap();
            let path = package.path().join(PLUGIN_MANIFEST_FILE);
            let manifest = fs::read_to_string(&path)
                .unwrap()
                .replace(&format!("^{RED_HOST_API_VERSION}"), "^0.10.0");
            fs::write(path, manifest).unwrap();
            let error = PluginPackageManifest::load(package.path()).unwrap_err();
            assert!(
                error.to_string().contains("command arguments introduced"),
                "{label}: {error}"
            );
        }
    }

    #[test]
    fn package_manifest_requires_current_api_for_command_scope() {
        for (label, plugin_source) in [
            (
                "declarative",
                r#"
                    #[red::command(name = "Test", scope = "global")]
                    pub fn test() {}
                "#,
            ),
            (
                "imperative",
                r#"
                    pub fn activate() {
                        red::add_command("Test", test, Json { scope: "global" });
                    }
                    fn test() {}
                "#,
            ),
            (
                "imperative-variable",
                r#"
                    pub fn activate() {
                        let metadata = Json { scope: "global" };
                        red::add_command("Test", test, metadata);
                    }
                    fn test() {}
                "#,
            ),
        ] {
            let package = tempfile::tempdir().unwrap();
            write_husk_package(package.path(), &format!("{label}-scope"), "1.0.0");
            fs::write(package.path().join("src/main.hk"), plugin_source).unwrap();
            let manifest_path = package.path().join(PLUGIN_MANIFEST_FILE);
            let source = fs::read_to_string(&manifest_path)
                .unwrap()
                .replace(&format!("^{RED_HOST_API_VERSION}"), "^0.6.0");
            fs::write(&manifest_path, source).unwrap();

            let error = PluginPackageManifest::load(package.path()).unwrap_err();

            assert!(
                error.to_string().contains("command scope introduced"),
                "{label}: {error}"
            );
            assert!(error.to_string().contains(COMMAND_SCOPE_API_VERSION));
        }
    }

    #[test]
    fn package_manifest_accepts_current_api_command_scope() {
        let package = tempfile::tempdir().unwrap();
        write_husk_package(package.path(), "current-scope", "1.0.0");
        fs::write(
            package.path().join("src/main.hk"),
            r#"
                #[red::command(name = "Test", scope = "global")]
                pub fn test() {}
            "#,
        )
        .unwrap();

        PluginPackageManifest::load(package.path()).unwrap();
    }

    #[tokio::test]
    async fn grammar_download_checks_size_before_reading_the_body() {
        let url = serve_http_once(Vec::new(), MAX_NATIVE_GRAMMAR_BYTES + 1).await;
        let err = download_artifact(&url, MAX_NATIVE_GRAMMAR_BYTES, "grammar", "native grammar")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("native grammar exceeds"));
    }

    #[tokio::test]
    async fn streamed_artifacts_check_the_limit_without_content_length() {
        for length in [32, 33] {
            let url = serve_http_once(vec![42; length], None).await;
            let outcome = download_artifact(&url, 32, "grammar", "native grammar").await;
            if length == 32 {
                assert_eq!(outcome.unwrap(), vec![42; 32]);
            } else {
                assert!(outcome
                    .unwrap_err()
                    .to_string()
                    .contains("native grammar exceeds"));
            }
        }
    }

    #[tokio::test]
    async fn downloaded_grammar_replaces_existing_destination() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(grammar_filename("buildspec"));

        fs::write(&path, b"original grammar").unwrap();
        let grammar = StagedArtifact::write(path.clone(), b"rejected grammar", false)
            .await
            .unwrap();
        let result: Result<()> = publication::transaction(directory.path(), |tx| {
            tx.install_artifact(grammar.file, &path)?;
            anyhow::bail!("approval failed")
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original grammar");
        StagedArtifact::write(path.clone(), b"replacement grammar", false)
            .await
            .unwrap()
            .publish()
            .unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"replacement grammar");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn catalog_archive_installs_as_an_independent_language_package() {
        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let (bytes, artifact) = catalog_archive();
        let package = catalog_package(artifact.clone());

        let installed = manager
            .install_catalog_archive(
                "https://raw.githubusercontent.com/codersauce/red-language-packs/main/catalog/v1.json",
                &package,
                &artifact,
                &bytes,
                false,
            )
            .await
            .unwrap();

        assert_eq!(installed.id.as_str(), "build-languages");
        assert_eq!(installed.languages, ["buildspec"]);
        assert!(!installed.has_husk);
        assert!(matches!(
            installed.source,
            PluginInstallSource::Catalog {
                package,
                artifact_sha256,
                ..
            } if package.as_str() == "build-languages" && artifact_sha256 == artifact.sha256
        ));
        assert!(installed
            .package_root
            .join("grammars/buildspec.so")
            .is_file());
    }

    #[tokio::test]
    async fn catalog_package_install_revalidates_caller_supplied_metadata() {
        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let (_, artifact) = catalog_archive();
        let package = catalog_package(artifact);

        let error = manager
            .install_catalog_package("https://example.com/catalog.json", &package, false)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("GitHub HTTPS"));
        assert!(manager.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn catalog_archive_accepts_uppercase_grammar_digests() {
        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let (bytes, mut artifact) = catalog_archive();
        for digest in artifact.grammars.values_mut() {
            *digest = digest.to_ascii_uppercase();
        }
        let package = catalog_package(artifact.clone());

        let installed = manager
            .install_catalog_archive(
                "https://raw.githubusercontent.com/codersauce/red-language-packs/main/catalog/v1.json",
                &package,
                &artifact,
                &bytes,
                false,
            )
            .await
            .unwrap();

        assert_eq!(installed.id.as_str(), "build-languages");
        assert!(installed
            .package_root
            .join("grammars/buildspec.so")
            .is_file());
    }

    #[tokio::test]
    async fn catalog_archive_rejects_mismatched_grammar_without_replacing_installation() {
        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let (bytes, mut artifact) = catalog_archive();
        artifact.grammars.insert(
            "buildspec".to_string(),
            "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".to_string(),
        );
        let package = catalog_package(artifact.clone());

        let error = manager
            .install_catalog_archive(
                "https://raw.githubusercontent.com/codersauce/red-language-packs/main/catalog/v1.json",
                &package,
                &artifact,
                &bytes,
                true,
            )
            .await
            .unwrap_err();

        assert!(error.to_string().contains("grammar digests"));
        assert!(manager.list().unwrap().is_empty());
    }

    #[test]
    fn catalog_archive_paths_reject_escape_and_absolute_components() {
        assert!(safe_archive_path(Path::new("../red-plugin.toml")).is_err());
        assert!(safe_archive_path(Path::new("/red-plugin.toml")).is_err());
        assert_eq!(
            safe_archive_path(Path::new("./queries/highlights.scm")).unwrap(),
            PathBuf::from("queries/highlights.scm")
        );
    }

    #[test]
    fn grammar_download_directory_creates_real_package_directories() {
        let package = tempfile::tempdir().unwrap();

        let directory =
            artifact_directory(package.path(), &[".red", "grammars", host_target()]).unwrap();

        assert_eq!(
            directory,
            package
                .path()
                .join(".red")
                .join("grammars")
                .join(host_target())
        );
        assert!(directory.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn grammar_download_directory_rejects_every_symlinked_component() {
        for depth in 0..3 {
            let package = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let components = [".red", "grammars", host_target()];
            let mut parent = package.path().to_path_buf();
            for component in components.iter().take(depth) {
                parent.push(component);
                fs::create_dir(&parent).unwrap();
            }
            let symlink = parent.join(components[depth]);
            std::os::unix::fs::symlink(outside.path(), &symlink).unwrap();

            let error = artifact_directory(package.path(), &components).unwrap_err();

            assert!(error.to_string().contains("regular directory"));
            assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn github_update_restores_previous_installation_when_grammar_approval_fails() {
        let config = tempfile::tempdir().unwrap();
        let previous = tempfile::tempdir().unwrap();
        write_language_package(previous.path(), "build-languages");
        let manager = PluginPackageManager::new(config.path());
        let original = manager.install_path(previous.path()).await.unwrap();
        let stage = manager.staging_dir().unwrap();
        let staging = stage.path().to_owned();
        write_oversized_native_language_package(&staging, "build-languages", "2.0.0");
        let manifest = PluginPackageManifest::load(&staging).unwrap();

        let error = manager
            .activate(
                PreparedInstallation {
                    local_root: None,
                    manifest,
                    stage,
                    source: PluginInstallSource::GitHub {
                        repository: "owner/test".into(),
                        requested_version: None,
                    },
                    grammars: Vec::new(),
                    digests: None,
                },
                true,
                None,
            )
            .unwrap_err();

        assert!(error.to_string().contains("safety limit"));
        let restored = manager.installed(&original.id).unwrap().unwrap();
        assert_eq!(restored.version, Version::parse("1.0.0").unwrap());
        assert_eq!(
            restored.package_root,
            previous.path().canonicalize().unwrap()
        );
        assert!(!staging.exists());
    }

    #[test]
    fn failed_github_grammar_approval_does_not_publish_new_installation() {
        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let destination = manager.packages_dir().join("build-languages");
        let stage = manager.staging_dir().unwrap();
        let staging = stage.path().to_owned();
        write_oversized_native_language_package(&staging, "build-languages", "1.0.0");
        let manifest = PluginPackageManifest::load(&staging).unwrap();

        let error = manager
            .activate(
                PreparedInstallation {
                    local_root: None,
                    manifest,
                    stage,
                    source: PluginInstallSource::GitHub {
                        repository: "owner/test".into(),
                        requested_version: None,
                    },
                    grammars: Vec::new(),
                    digests: None,
                },
                true,
                None,
            )
            .unwrap_err();

        assert!(error.to_string().contains("safety limit"));
        assert!(!destination.exists());
        assert!(manager.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rpc_package_installs_and_validates_bare_and_relative_commands() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_rpc_package(package.path(), "^0.19.0", "python3");
        let manager = PluginPackageManager::new(config.path());

        let installed = manager.install_path(package.path()).await.unwrap();
        let manifest = PluginPackageManifest::load(&installed.package_root).unwrap();

        assert!(installed.has_rpc);
        assert!(!installed.has_husk);
        assert!(!installed.has_companion);
        assert!(installed.restart_required());
        assert_eq!(installed.modality_label(), "JSON-RPC");
        assert_eq!(
            manifest.rpc.as_ref().unwrap().command.as_deref(),
            Some("python3")
        );
        assert_eq!(manifest.rpc.as_ref().unwrap().args, ["plugin.py"]);

        fs::create_dir(package.path().join("bin")).unwrap();
        fs::write(package.path().join("bin/document-tools"), "executable").unwrap();
        write_rpc_package(package.path(), "^0.19.0", "bin/document-tools");
        let manifest = PluginPackageManifest::load(package.path()).unwrap();

        assert_eq!(
            manifest.rpc.as_ref().unwrap().command.as_deref(),
            Some("bin/document-tools")
        );
    }

    #[test]
    fn rpc_executables_resolve_target_command_then_generic_then_artifact() {
        let package = tempfile::tempdir().unwrap();
        write_rpc_artifact_package(package.path(), "1.0.0", "^0.19.0");
        let mut manifest = PluginPackageManifest::load(package.path()).unwrap();

        assert!(manifest.rpc_command(package.path()).is_none());

        let downloaded = package
            .path()
            .join(".red")
            .join("bin")
            .join(rpc_binary_name());
        fs::create_dir_all(downloaded.parent().unwrap()).unwrap();
        fs::write(&downloaded, "artifact").unwrap();
        assert_eq!(manifest.rpc_command(package.path()), Some(downloaded));

        manifest.rpc.as_mut().unwrap().command = Some("python3".to_string());
        assert_eq!(
            manifest.rpc_command(package.path()),
            Some(PathBuf::from("python3"))
        );

        let target_command = package.path().join("bin/document-tools");
        fs::create_dir_all(target_command.parent().unwrap()).unwrap();
        fs::write(&target_command, "target command").unwrap();
        manifest
            .rpc
            .as_mut()
            .unwrap()
            .commands
            .insert(host_target().to_string(), "bin/document-tools".to_string());
        assert_eq!(manifest.rpc_command(package.path()), Some(target_command));

        write_rpc_artifact_package(package.path(), "1.0.0", "^0.18.0");
        let error = PluginPackageManifest::load(package.path()).unwrap_err();
        assert!(error.to_string().contains("require red_api = \"^0.19.0\""));
    }

    #[tokio::test]
    async fn rpc_artifact_rejections_preserve_the_installed_version() {
        let config = tempfile::tempdir().unwrap();
        let previous = tempfile::tempdir().unwrap();
        write_rpc_package(previous.path(), "^0.19.0", "python3");
        let manager = PluginPackageManager::new(config.path());
        let installed = manager.install_path(previous.path()).await.unwrap();
        let staging = tempfile::tempdir().unwrap();
        write_rpc_artifact_package(staging.path(), "2.0.0", "^0.19.0");
        let mut manifest = PluginPackageManifest::load(staging.path()).unwrap();

        let bytes = b"native RPC executable".to_vec();
        let url = serve_http_once(bytes.clone(), bytes.len() as u64).await;
        manifest
            .rpc
            .as_mut()
            .unwrap()
            .artifacts
            .get_mut(host_target())
            .unwrap()
            .url = url;
        let error = manager
            .install_rpc_artifact(&manifest, staging.path())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("checksum mismatch"));

        let url = serve_http_once(Vec::new(), MAX_EXECUTABLE_ARTIFACT_BYTES as u64 + 1).await;
        manifest
            .rpc
            .as_mut()
            .unwrap()
            .artifacts
            .get_mut(host_target())
            .unwrap()
            .url = url;
        let error = manager
            .install_rpc_artifact(&manifest, staging.path())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("safety limit"));
        assert_eq!(
            manager.installed(&installed.id).unwrap().unwrap().version,
            Version::parse("1.0.0").unwrap()
        );

        let url = serve_http_once(bytes.clone(), bytes.len() as u64).await;
        let artifact = manifest
            .rpc
            .as_mut()
            .unwrap()
            .artifacts
            .get_mut(host_target())
            .unwrap();
        artifact.url = url;
        artifact.sha256 = format!("{:x}", Sha256::digest(&bytes));
        manager
            .install_rpc_artifact(&manifest, staging.path())
            .await
            .unwrap();
        let executable = staging
            .path()
            .join(".red")
            .join("bin")
            .join(rpc_binary_name());
        assert_eq!(fs::read(&executable).unwrap(), bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_ne!(
                fs::metadata(executable).unwrap().permissions().mode() & 0o111,
                0
            );
        }
    }

    #[test]
    fn rpc_package_rejects_ambiguous_modalities_and_old_host_api() {
        let package = tempfile::tempdir().unwrap();
        write_rpc_package(package.path(), "^0.19.0", "python3");
        let manifest_path = package.path().join(PLUGIN_MANIFEST_FILE);
        let source = fs::read_to_string(&manifest_path).unwrap();
        let cases = [
            (
                source.replace(
                    "red_api = \"^0.19.0\"",
                    "red_api = \"^0.19.0\"\nentry = \"plugin.hk\"",
                ),
                "Husk entrypoint",
            ),
            (
                format!("{source}\n[companion]\ncommand = \"bin/companion\"\n"),
                "native companion",
            ),
            (
                source.replace("red_api = \"^0.19.0\"", "red_api = \"^0.18.0\""),
                "require red_api",
            ),
        ];

        for (source, expected) in cases {
            fs::write(&manifest_path, source).unwrap();
            let error = PluginPackageManifest::load(package.path()).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "expected `{expected}` in {error:#}"
            );
        }
    }

    #[test]
    fn rpc_command_paths_must_name_files_inside_the_package() {
        let package = tempfile::tempdir().unwrap();
        let absolute_command = package.path().join("document-tools");

        for (command, expected) in [
            ("../document-tools", "unsafe component"),
            (absolute_command.to_str().unwrap(), "package-relative"),
            ("bin/missing", "does not exist"),
        ] {
            write_rpc_package(package.path(), "^0.19.0", command);
            let error = PluginPackageManifest::load(package.path()).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "expected `{expected}` in {error:#}"
            );
        }
    }

    #[test]
    fn catalog_language_manifest_rejects_rpc_content() {
        let root = tempfile::tempdir().unwrap();
        write_language_package(root.path(), "build-languages");
        let manifest_path = root.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str("\n[rpc]\ncommand = \"python3\"\n");
        fs::write(&manifest_path, source).unwrap();
        let manifest = PluginPackageManifest::load(root.path()).unwrap();
        let artifact = CatalogArtifact {
            url: "https://github.com/codersauce/red-language-packs/releases/download/test/test.tar.gz".to_string(),
            sha256: "a".repeat(64),
            size: 1,
            grammars: BTreeMap::new(),
        };
        let package = catalog_package(artifact.clone());

        let error =
            validate_catalog_manifest(&package, &artifact, &manifest, root.path()).unwrap_err();

        assert!(error.to_string().contains("executable plugins"));
    }

    #[tokio::test]
    async fn language_only_package_installs_without_husk_or_native_companion() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_language_package(package.path(), "build-languages");
        let query_dir = package.path().join("queries");
        fs::create_dir_all(&query_dir).unwrap();
        fs::write(
            query_dir.join("textobjects.scm"),
            "(function_item) @function.outer",
        )
        .unwrap();
        fs::write(query_dir.join("indents.scm"), "\"{\" @indent.begin").unwrap();
        let manifest_path = package.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str("textobjects = [\"queries/textobjects.scm\"]\n");
        source.push_str("indents = [\"queries/indents.scm\"]\n");
        fs::write(&manifest_path, source).unwrap();
        let manager = PluginPackageManager::new(config.path());

        let installed = manager.install_path(package.path()).await.unwrap();
        let manifest = PluginPackageManifest::load(&installed.package_root).unwrap();

        assert_eq!(installed.id.as_str(), "build-languages");
        assert!(installed.has_languages);
        assert!(!installed.has_companion);
        assert_eq!(manifest.languages["buildspec"].filenames, ["Buildfile"]);
        assert!(manifest.husk_entry(&installed.package_root).is_none());

        let mut loaded =
            Config::load_user_toml("", &config.path().join("config.toml"), &[]).unwrap();
        merge_package_languages(&mut loaded.config, &manifest, &installed.package_root);
        assert_eq!(
            loaded.config.languages["buildspec"]
                .grammar
                .as_ref()
                .unwrap()
                .textobjects,
            [installed.package_root.join("queries/textobjects.scm")]
        );
        assert_eq!(
            loaded.config.languages["buildspec"]
                .grammar
                .as_ref()
                .unwrap()
                .indents,
            [installed.package_root.join("queries/indents.scm")]
        );
        let old_api = fs::read_to_string(&manifest_path)
            .unwrap()
            .replace(&format!("^{RED_HOST_API_VERSION}"), "^0.11.0");
        fs::write(&manifest_path, old_api).unwrap();
        assert!(PluginPackageManifest::load(package.path())
            .unwrap_err()
            .to_string()
            .contains(INDENTATION_API_VERSION));
    }

    #[tokio::test]
    async fn official_python_pack_keeps_only_a_previously_active_formatter() {
        use crate::{
            language::finalize_language_configuration, plugin::catalog::DEFAULT_PLUGIN_CATALOG_URL,
        };

        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let id = PluginId::parse("python-language").unwrap();
        let root = manager.packages_dir().join(id.as_str());
        fs::create_dir_all(&root).unwrap();
        let grammar = root.join("python.so");
        fs::write(&grammar, b"this must never be loaded").unwrap();
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            r#"
[plugin]
id = "python-language"
name = "Python language support"
version = "0.3.0"
red_api = "^0.12.0"
[languages.python]
extensions = ["py", "pyw", "pyi"]
[languages.python.grammar]
path = "python.so"
[languages.python.lsp]
command = "pyright-langserver"
[languages.python.formatter]
name = "Black"
command = "black"
"#,
        )
        .unwrap();
        let version = Version::parse("0.3.0").unwrap();
        let record = PluginInstallRecord {
            schema_version: 1,
            id: id.clone(),
            version: version.clone(),
            enabled: true,
            source: PluginInstallSource::Catalog {
                catalog_url: DEFAULT_PLUGIN_CATALOG_URL.into(),
                package: id.clone(),
                version,
                resolved_commit: "0".repeat(40),
                artifact_url: "https://github.com/codersauce/red-language-packs/releases/download/python/python.tar.gz".into(),
                artifact_sha256: "a".repeat(64),
            },
            package_root: root.clone(),
            installed_at_ms: 0,
        };
        write_record(&root, &record).unwrap();
        let python = |source: &str| {
            let mut loaded =
                Config::load_user_toml(source, &config.path().join("config.toml"), &[]).unwrap();
            finalize_language_configuration(&mut loaded, config.path()).unwrap();
            assert!(loaded.is_clean(), "{:?}", loaded.diagnostics);
            loaded.config.languages.remove("python").unwrap_or_default()
        };

        assert_eq!(python(""), LanguageConfig::default());
        GrammarTrustStore::new(config.path())
            .trust_path(&grammar)
            .unwrap();
        let active = python("[languages.python]\nshiftwidth = 2");
        assert!(active.grammar.is_none() && active.lsp.is_none());
        assert_eq!(active.indentation.shiftwidth, Some(2));
        assert_eq!(active.formatter.unwrap().command, "black");
        let custom = python("[languages.python.formatter]\nname = 'Custom'\ncommand = 'custom'");
        assert_eq!(custom.formatter.unwrap().command, "custom");
        assert!(!config.path().join("grammar-cache").exists());
        assert_eq!(manager.require_record(&id).unwrap(), record);
        assert!(manager.update_all().await.is_empty());
        assert!(manager.update_all_with_trust(true).await.is_empty());
        assert!(manager
            .update(&id)
            .await
            .unwrap_err()
            .to_string()
            .contains("built into Red"));

        let custom = tempfile::tempdir().unwrap();
        write_custom_python_pack(custom.path(), "z-python");
        let other = manager.install_path(custom.path()).await.unwrap();
        assert_eq!(python("").grammar.unwrap().builtin.as_deref(), Some("rust"));
        manager.remove(&other.id, false).unwrap();

        manager.set_enabled(&id, false).unwrap();
        assert_eq!(python(""), LanguageConfig::default());
        manager.set_enabled(&id, true).unwrap();
        fs::write(&grammar, b"displaced grammar").unwrap();
        assert_eq!(python(""), LanguageConfig::default());
        fs::remove_file(&grammar).unwrap();
        assert_eq!(python(""), LanguageConfig::default());
        manager.remove(&id, false).unwrap();
        assert_eq!(python(""), LanguageConfig::default());
    }

    fn write_custom_python_pack(root: &Path, id: &str) {
        fs::write(
            root.join(PLUGIN_MANIFEST_FILE),
            format!(
                r#"
[plugin]
id = "{id}"
name = "Custom Python"
version = "1.0.0"
red_api = "^0.12.0"
[languages.python.grammar]
builtin = "rust"
"#
            ),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn custom_python_pack_with_the_official_id_keeps_its_grammar() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_custom_python_pack(package.path(), "python-language");
        let manager = PluginPackageManager::new(config.path());
        manager.install_path(package.path()).await.unwrap();
        let active = manager.active_packages().unwrap();
        let python = &active[0].manifest.languages["python"];
        assert_eq!(
            python.grammar.as_ref().unwrap().builtin.as_deref(),
            Some("rust")
        );
    }

    #[tokio::test]
    async fn reviewed_install_rolls_back_if_any_local_grammar_changes() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_native_language_package(package.path(), "build-languages", b"first");
        let path = package.path().join(PLUGIN_MANIFEST_FILE);
        let mut manifest = fs::read_to_string(&path).unwrap();
        manifest.push_str(
            r#"
[languages.helper.grammar]
path = "grammars/helper.so"
symbol = "tree_sitter_helper"
"#,
        );
        fs::write(path, manifest).unwrap();
        let helper = package.path().join("grammars/helper.so");
        fs::write(&helper, b"second").unwrap();
        let manager = PluginPackageManager::new(config.path());
        let review = manager.review_path(package.path()).await.unwrap();
        assert_eq!(review.grammar_count, 2);
        fs::write(&helper, b"replaced before activation").unwrap();
        let error = manager.activate_review(review, true).unwrap_err();
        assert!(error.to_string().contains("changed since confirmation"));
        assert!(manager.list().unwrap().is_empty());
        assert!(!config.path().join("trusted-grammars.json").exists());
    }

    #[tokio::test]
    async fn reviewed_update_preserves_previously_declined_and_revoked_approvals() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_native_language_package(package.path(), "build-languages", b"first");
        let manager = PluginPackageManager::new(config.path());
        let plugin = manager.install_path(package.path()).await.unwrap();
        let review = manager.review_update(&plugin.id).await.unwrap();
        assert!(review.preserve_unapproved);
        manager.activate_review(review, true).unwrap();
        let review = manager.review_update(&plugin.id).await.unwrap();
        assert!(!review.preserve_unapproved);
        assert!(!review.changed);
        let store = GrammarTrustStore::new(config.path());
        let grammar = package.path().join("grammars/buildspec.so");
        fs::write(&grammar, b"new local build").unwrap();
        let review = manager.review_update(&plugin.id).await.unwrap();
        assert!(review.changed);
        manager.activate_review(review, true).unwrap();
        assert!(store.is_approved(&grammar).unwrap());
        store.revoke_path(&grammar).unwrap();
        assert!(
            manager
                .review_update(&plugin.id)
                .await
                .unwrap()
                .preserve_unapproved
        );
    }

    #[tokio::test]
    async fn only_new_native_code_from_outside_the_official_catalog_needs_an_answer() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_native_language_package(package.path(), "build-languages", b"first");
        let manager = PluginPackageManager::new(config.path());
        let mut review = manager.review_path(package.path()).await.unwrap();
        assert_eq!(review.approval(false, false), Approval::Ask);
        assert_eq!(review.approval(true, false), Approval::Grant);
        assert_eq!(review.approval(false, true), Approval::Skip);
        assert_eq!(review.grammar_languages(), ["buildspec"]);

        let local = review.prepared.source.clone();
        for (url, expected) in [
            (DEFAULT_PLUGIN_CATALOG_URL, Approval::Grant),
            ("https://example.com/catalog.json", Approval::Ask),
        ] {
            review.prepared.source = PluginInstallSource::Catalog {
                catalog_url: url.into(),
                package: PluginId::parse("build-languages").unwrap(),
                version: Version::new(1, 0, 0),
                resolved_commit: String::new(),
                artifact_url: String::new(),
                artifact_sha256: String::new(),
            };
            assert_eq!(review.approval(false, false), expected, "{url}");
        }
        review.prepared.source = local;

        // Unchanged approved bytes need no second answer. Changed bytes do.
        let plugin = manager.activate_review(review, true).unwrap();
        let review = manager.review_update(&plugin.id).await.unwrap();
        assert_eq!(review.approval(false, false), Approval::Grant);
        let grammar = package.path().join("grammars/buildspec.so");
        fs::write(&grammar, b"second").unwrap();
        let review = manager.review_update(&plugin.id).await.unwrap();
        assert_eq!(review.approval(false, false), Approval::Ask);
        manager.activate_review(review, false).unwrap();
        GrammarTrustStore::new(config.path())
            .revoke_path(&grammar)
            .unwrap();
        let review = manager.review_update(&plugin.id).await.unwrap();
        assert_eq!(review.approval(false, false), Approval::Skip);
    }

    #[tokio::test]
    async fn installed_grammar_approval_is_bound_to_the_confirmed_digest() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        let original = b"original native grammar";
        write_native_language_package(package.path(), "build-languages", original);
        let manager = PluginPackageManager::new(config.path());
        let installed = manager.install_path(package.path()).await.unwrap();
        let digests = manager.package_grammar_digests(&installed.id).unwrap();

        assert_eq!(
            digests["buildspec"],
            format!("{:x}", Sha256::digest(original))
        );

        let grammar = package.path().join("grammars/buildspec.so");
        fs::write(&grammar, b"changed after confirmation").unwrap();
        let error = manager
            .trust_package_grammars_exact(&installed.id, &digests)
            .unwrap_err();
        assert!(error.to_string().contains("changed since confirmation"));

        fs::write(&grammar, original).unwrap();
        manager
            .trust_package_grammars_exact(&installed.id, &digests)
            .unwrap();
        assert!(GrammarTrustStore::new(config.path())
            .approved_grammar_path(&grammar, false)
            .is_ok());
    }

    #[test]
    fn language_only_manifest_declares_native_highlighting_and_lsp() {
        let manifest: PluginPackageManifest = toml::from_str(&format!(
            r#"
schema_version = 1

[plugin]
id = "acme-language"
name = "Acme language support"
version = "0.1.0"
red_api = "^{RED_HOST_API_VERSION}"

[languages.acme]
extensions = ["acme"]
filenames = ["Acmefile"]
comment = "// %s"

[languages.acme.grammar]
path = "grammars/acme.so"
symbol = "tree_sitter_acme"
highlights = ["queries/highlights.scm"]
textobjects = ["queries/textobjects.scm"]

[languages.acme.lsp]
command = "acme-language-server"
root_markers = ["Acmefile", ".git"]
"#
        ))
        .unwrap();
        let language = manifest.languages.get("acme").unwrap();
        let grammar = language.grammar.as_ref().unwrap();
        let server = language.lsp.as_ref().unwrap();

        assert_eq!(manifest.plugin.id.as_str(), "acme-language");
        assert_eq!(language.extensions, ["acme"]);
        assert_eq!(language.filenames, ["Acmefile"]);
        assert_eq!(language.comment.as_deref(), Some("// %s"));
        assert_eq!(grammar.path.as_deref(), Some(Path::new("grammars/acme.so")));
        assert_eq!(grammar.symbol.as_deref(), Some("tree_sitter_acme"));
        assert_eq!(
            grammar.highlights,
            [PathBuf::from("queries/highlights.scm")]
        );
        assert_eq!(
            grammar.textobjects,
            [PathBuf::from("queries/textobjects.scm")]
        );
        assert_eq!(server.command.as_deref(), Some("acme-language-server"));
        assert_eq!(server.root_markers, ["Acmefile", ".git"]);
    }

    #[test]
    fn language_package_rejects_unsafe_grammar_paths_and_unverified_urls() {
        let package = tempfile::tempdir().unwrap();
        write_language_package(package.path(), "build-languages");
        let manifest_path = package.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str("path = \"../unsafe.so\"\n");
        fs::write(&manifest_path, source).unwrap();
        assert!(PluginPackageManifest::load(package.path())
            .unwrap_err()
            .to_string()
            .contains("unsafe component"));

        write_language_package(package.path(), "build-languages");
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str("textobjects = [\"../unsafe.scm\"]\n");
        fs::write(&manifest_path, source).unwrap();
        assert!(PluginPackageManifest::load(package.path())
            .unwrap_err()
            .to_string()
            .contains("unsafe component"));

        write_language_package(package.path(), "build-languages");
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str(
            "\n[languages.buildspec.grammar.targets.aarch64-apple-darwin]\nurl = \"https://example.com/grammar.so\"\nsha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\n",
        );
        fs::write(&manifest_path, source).unwrap();
        assert!(PluginPackageManifest::load(package.path())
            .unwrap_err()
            .to_string()
            .contains("GitHub HTTPS"));
    }

    #[test]
    fn rejects_unsafe_manifest_paths() {
        let directory = tempfile::tempdir().unwrap();
        write_package(directory.path(), "test", "1.0.0");
        let source = fs::read_to_string(directory.path().join(PLUGIN_MANIFEST_FILE))
            .unwrap()
            .replace("src/main.lua", "../main.lua");
        fs::write(directory.path().join(PLUGIN_MANIFEST_FILE), source).unwrap();

        assert!(PluginPackageManifest::load(directory.path())
            .unwrap_err()
            .to_string()
            .contains("unsafe component"));
    }

    #[test]
    fn rejects_keymap_prefix_conflicts() {
        let directory = tempfile::tempdir().unwrap();
        write_package(directory.path(), "test", "1.0.0");
        let manifest_path = directory.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str(
            r#"

[keymaps.normal]
"Space R" = "Test"
"Space R g" = "Test"
"#,
        );
        fs::write(manifest_path, source).unwrap();

        let error = PluginPackageManifest::load(directory.path()).unwrap_err();
        assert!(error.to_string().contains("keymap prefix conflict"));
        assert!(error.to_string().contains("Space R"));
        assert!(error.to_string().contains("Space R g"));
    }

    #[test]
    fn accepts_keymap_siblings_under_a_shared_prefix() {
        let directory = tempfile::tempdir().unwrap();
        write_package(directory.path(), "test", "1.0.0");
        let manifest_path = directory.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str(
            r#"

[keymaps.normal]
"Space R g" = "Test"
"Space R n" = "Test"
"#,
        );
        fs::write(manifest_path, source).unwrap();

        PluginPackageManifest::load(directory.path()).unwrap();
    }

    #[test]
    fn rejects_keymaps_for_unsupported_modes() {
        let directory = tempfile::tempdir().unwrap();
        write_package(directory.path(), "test", "1.0.0");
        let manifest_path = directory.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str(
            r#"

[keymaps.select]
"Space R" = "Test"
"#,
        );
        fs::write(manifest_path, source).unwrap();

        let error = PluginPackageManifest::load(directory.path()).unwrap_err();
        assert!(error.to_string().contains("unsupported mode `select`"));
    }

    #[tokio::test]
    async fn local_install_preserves_source_and_data_across_remove() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_package(package.path(), "test", "1.0.0");
        let manager = PluginPackageManager::new(config.path());
        let plugin = manager.install_path(package.path()).await.unwrap();
        assert_eq!(plugin.id.as_str(), "test");
        assert_eq!(plugin.package_root, package.path().canonicalize().unwrap());

        let data = config.path().join("plugin-data/test/session.json");
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        fs::write(&data, "{}").unwrap();
        manager.remove(&plugin.id, false).unwrap();
        assert!(data.exists());
    }

    #[tokio::test]
    async fn purge_removes_plugin_data_and_rpc_storage_without_affecting_other_plugins() {
        let config = tempfile::tempdir().unwrap();
        let alpha_pkg = tempfile::tempdir().unwrap();
        let beta_pkg = tempfile::tempdir().unwrap();
        write_package(alpha_pkg.path(), "alpha-status", "1.0.0");
        write_package(beta_pkg.path(), "other-plugin", "1.0.0");
        let manager = PluginPackageManager::new(config.path());
        let alpha = manager.install_path(alpha_pkg.path()).await.unwrap();
        let _beta = manager.install_path(beta_pkg.path()).await.unwrap();

        let alpha_data = config.path().join("plugin-data/alpha-status/session.json");
        let other_data = config.path().join("plugin-data/other-plugin/session.json");
        fs::create_dir_all(alpha_data.parent().unwrap()).unwrap();
        fs::create_dir_all(other_data.parent().unwrap()).unwrap();
        fs::write(&alpha_data, "{\"count\":31}").unwrap();
        fs::write(&other_data, "{\"count\":72}").unwrap();

        let prefs_path = config.path().join("preferences.json");
        let mut prefs = crate::preferences::PreferencesStore::load(&prefs_path);
        prefs
            .set_plugin_storage("alpha-status", "count", serde_json::json!(31))
            .unwrap();
        prefs
            .set_plugin_storage("alpha-status", "workspace:count", serde_json::json!(31))
            .unwrap();
        prefs
            .set_plugin_storage("alpha-status-extra", "count", serde_json::json!(99))
            .unwrap();
        prefs
            .set_plugin_storage("other-plugin", "count", serde_json::json!(72))
            .unwrap();

        manager.remove(&alpha.id, false).unwrap();
        assert!(alpha_data.exists());
        let after_remove = crate::preferences::PreferencesStore::load(&prefs_path);
        assert_eq!(
            after_remove.plugin_storage("alpha-status", "count"),
            Some(&serde_json::json!(31))
        );
        assert_eq!(
            after_remove.plugin_storage("other-plugin", "count"),
            Some(&serde_json::json!(72))
        );

        let alpha = manager.install_path(alpha_pkg.path()).await.unwrap();
        manager.remove(&alpha.id, true).unwrap();
        assert!(!alpha_data.exists());
        assert!(other_data.exists());
        let after_purge = crate::preferences::PreferencesStore::load(&prefs_path);
        assert_eq!(after_purge.plugin_storage("alpha-status", "count"), None);
        assert_eq!(
            after_purge.plugin_storage("alpha-status", "workspace:count"),
            None
        );
        assert_eq!(
            after_purge.plugin_storage("alpha-status-extra", "count"),
            Some(&serde_json::json!(99))
        );
        assert_eq!(
            after_purge.plugin_storage("other-plugin", "count"),
            Some(&serde_json::json!(72))
        );
    }

    #[tokio::test]
    async fn a_damaged_package_leaves_the_others_and_can_be_removed() {
        type Damage = fn(record: &Path, checkout: &Path);
        let damages: [Damage; 5] = [
            |record, _| fs::write(record, "{\"id\":").unwrap(),
            |_, checkout| fs::write(checkout.join(PLUGIN_MANIFEST_FILE), "[plug").unwrap(),
            |_, checkout| fs::remove_file(checkout.join(PLUGIN_MANIFEST_FILE)).unwrap(),
            |_, checkout| fs::remove_dir_all(checkout).unwrap(),
            |_, checkout| fs::remove_file(checkout.join("src/main.lua")).unwrap(),
        ];
        for damage in damages {
            let config = tempfile::tempdir().unwrap();
            let checkouts = tempfile::tempdir().unwrap();
            let manager = PluginPackageManager::new(config.path());
            let mut ids = Vec::new();
            for id in ["bad", "good"] {
                let checkout = checkouts.path().join(id);
                fs::create_dir(&checkout).unwrap();
                write_package(&checkout, id, "1.0.0");
                ids.push(manager.install_path(&checkout).await.unwrap().id);
            }
            damage(
                &manager.packages_dir().join("bad").join(INSTALL_RECORD_FILE),
                &checkouts.path().join("bad"),
            );

            let mut loaded =
                crate::config::Config::load_user_toml("", &config.path().join("config.toml"), &[])
                    .unwrap();
            let active = crate::language::active_packages(&mut loaded, config.path());
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].manifest.plugin.id.as_str(), "good");
            assert_eq!(loaded.diagnostics.len(), 1);
            assert_eq!(loaded.diagnostics[0].code, "CFG304");

            assert_eq!(manager.list().unwrap().len(), 1);
            assert_eq!(manager.damaged().unwrap()[0].name, "bad");
            manager.remove(&ids[0], false).unwrap();
            assert!(manager.damaged().unwrap().is_empty());
            assert!(manager.remove(&ids[0], false).is_err());
        }
    }

    #[tokio::test]
    async fn a_local_install_cannot_replace_its_own_source() {
        let config = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        let source = manager.packages_dir().join("test");
        fs::create_dir_all(&source).unwrap();
        write_package(&source, "test", "1.0.0");
        assert!(manager.install_path(&source).await.is_err());
        assert!(PluginPackageManifest::load(&source).is_ok());
        assert!(manager.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_prepared_update_respects_disable_and_removal() {
        let config = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let manager = PluginPackageManager::new(config.path());
        write_package(checkout.path(), "test", "1.0.0");
        let id = manager.install_path(checkout.path()).await.unwrap().id;
        let old = manager.require_record(&id).unwrap();
        let prepared = manager.prepare_path(checkout.path()).await.unwrap();
        manager.set_enabled(&id, false).unwrap();
        assert!(
            !manager
                .activate(prepared, false, Some(old))
                .unwrap()
                .enabled
        );
        let old = manager.require_record(&id).unwrap();
        let prepared = manager.prepare_path(checkout.path()).await.unwrap();
        manager.remove(&id, false).unwrap();
        assert!(manager.activate(prepared, false, Some(old)).is_err());
        assert!(manager.installed(&id).unwrap().is_none());
        let unmanaged = manager.packages_dir().join("test");
        fs::create_dir(&unmanaged).unwrap();
        fs::write(unmanaged.join("notes"), b"owned").unwrap();
        assert!(manager.install_path(checkout.path()).await.is_err());
        assert!(manager.remove(&id, false).is_err());
        assert!(unmanaged.join("notes").is_file());
    }

    #[tokio::test]
    async fn disable_and_update_local_install_are_transactional() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_package(package.path(), "test", "1.0.0");
        let manager = PluginPackageManager::new(config.path());
        let plugin = manager.install_path(package.path()).await.unwrap();
        manager.set_enabled(&plugin.id, false).unwrap();
        assert!(!manager.installed(&plugin.id).unwrap().unwrap().enabled);

        write_package(package.path(), "test", "1.1.0");
        let updated = manager.update(&plugin.id).await.unwrap();
        assert_eq!(updated.version, Version::parse("1.1.0").unwrap());
        assert!(!updated.enabled);

        manager.set_enabled(&plugin.id, true).unwrap();
        let updated = manager.update(&plugin.id).await.unwrap();
        assert!(updated.enabled);
    }

    #[tokio::test]
    async fn installed_package_declares_legacy_session_import_without_host_product_knowledge() {
        let config = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        write_package(package.path(), "extracted-feature", "1.0.0");
        let manifest_path = package.path().join(PLUGIN_MANIFEST_FILE);
        let mut source = fs::read_to_string(&manifest_path).unwrap();
        source.push_str(
            r#"

[migration.legacy_session_fields]
old_feature = "legacy_session"
"#,
        );
        fs::write(manifest_path, source).unwrap();

        let manager = PluginPackageManager::new(config.path());
        manager.install_path(package.path()).await.unwrap();
        let legacy = BTreeMap::from([(
            "old_feature".to_string(),
            serde_json::json!({ "version": 1 }),
        )]);
        let imports = manager.legacy_session_imports(&legacy).unwrap();

        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].0.as_str(), "extracted-feature");
        assert_eq!(imports[0].1, "legacy_session");
        assert_eq!(imports[0].2, serde_json::json!({ "version": 1 }));
        assert_eq!(
            legacy.get("old_feature"),
            Some(&serde_json::json!({ "version": 1 }))
        );
    }
}
