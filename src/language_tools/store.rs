//! Choices are private to the profile. Keep prior versions until explicitly
//! forgotten, and never replace a system, project or active executable.
use super::{recipe::Release, Change, Tool};
use crate::{
    config::{Config, LanguageFormatterConfig},
    plugin::package::{ActivePackage, PluginInstallSource},
    private_storage::{replace_contents, WorkspaceLock},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) fn hash(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

pub(super) fn digest(path: &Path) -> Result<String> {
    let info = fs::metadata(path)?;
    ensure!(
        info.is_file() && info.len() <= 256 * 1024 * 1024,
        "not a regular tool file"
    );
    let mut h = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?.take(info.len()), &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

pub(super) fn origin(package: &ActivePackage) -> String {
    match &package.source {
        PluginInstallSource::GitHub { repository, .. } => format!("github:{repository}"),
        PluginInstallSource::Path { path } => format!("path:{}", path.display()),
        PluginInstallSource::Catalog { catalog_url, .. } => format!(
            "catalog:{catalog_url}:{}",
            package.manifest.plugin.repository.as_deref().unwrap_or("")
        ),
    }
}

pub(super) fn key(package: &ActivePackage, id: &str, role: &str) -> String {
    let language = &package.manifest.languages[id];
    let spec = if role == "lsp" {
        json!(language.lsp)
    } else {
        json!(language.formatter)
    };
    hash(&json!([
        origin(package),
        package.manifest.plugin.id,
        id,
        role,
        spec,
        crate::grammar::host_target()
    ]))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Installation {
    pub path: PathBuf,
    pub version: Option<String>,
    pub artifact: Option<String>,
    pub(super) sha256: String,
    pub k1_home: Option<PathBuf>,
    pub plugins: BTreeMap<String, PathBuf>,
    required: Vec<PathBuf>,
    #[serde(default)]
    hashes: BTreeMap<PathBuf, String>,
}

impl Installation {
    pub(super) fn external(path: PathBuf, command: &str) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let k1_home = if command == "k1lsp" {
            Some(super::discovery::k1_home(&path).context("Missing K1 modules")?)
        } else {
            None
        };
        Ok(Self {
            sha256: digest(&path)?,
            path,
            version: None,
            artifact: None,
            k1_home,
            plugins: BTreeMap::new(),
            required: vec![],
            hashes: BTreeMap::new(),
        })
    }

    pub fn valid(&self) -> bool {
        self.path.is_absolute()
            && crate::utils::find_executable(&self.path.to_string_lossy()).is_some()
            && digest(&self.path).is_ok_and(|d| d == self.sha256)
            && self.required.iter().all(|p| p.exists())
            && self
                .hashes
                .iter()
                .all(|(p, h)| digest(p).is_ok_and(|actual| &actual == h))
            && self.plugins.values().all(|p| p.is_file())
    }

    pub fn format(&self, format: &LanguageFormatterConfig) -> LanguageFormatterConfig {
        let mut result = format.clone();
        result.command = self.path.to_string_lossy().into_owned();
        for arg in &mut result.args {
            if let Some(path) = arg
                .strip_prefix("--plugin=")
                .and_then(|name| self.plugins.get(name))
            {
                *arg = format!("--plugin={}", path.display());
            }
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Choice {
    pub active: Installation,
    pub previous: Option<Installation>,
    pub latest: bool,
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Store {
    pub choices: BTreeMap<String, Choice>,
    pub groups: BTreeMap<String, super::profiles::Saved>,
    pub upstream: BTreeMap<String, (String, u64)>,
}

impl Store {
    pub fn load(dir: &Path) -> Result<Self> {
        Ok(crate::private_storage::read_json(
            &dir.join("language-tools.json"),
            "language tools",
            4 << 20,
        )?
        .unwrap_or_default())
    }

    pub(super) fn modify(dir: &Path, change: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        fs::create_dir_all(dir)?;
        let _lock = WorkspaceLock::acquire(&dir.join(".language-tools.lock"))?;
        let mut store = Self::load(dir)?;
        change(&mut store)?;
        let bytes = serde_json::to_vec_pretty(&store)?;
        ensure!(bytes.len() <= 4 << 20, "Tool selection file is full");
        replace_contents(&dir.join("language-tools.json"), &bytes)?;
        Ok(())
    }
}

/// Auxiliary configuration derived at startup and language reload only.
#[derive(Default, Debug, Clone)]
pub struct EffectiveTools {
    pub(super) explicit: HashSet<String>,
    pub(super) formatters: BTreeMap<String, BTreeMap<PathBuf, LanguageFormatterConfig>>,
}

pub(super) fn scoped(key: &str, project: Option<&Path>) -> String {
    match project {
        None => key.to_owned(),
        Some(dir) => format!("{key}:{}", dir.display()),
    }
}

impl EffectiveTools {
    pub(crate) fn formatter<'a>(
        &'a self,
        config: &'a Config,
        id: &str,
        file: Option<&Path>,
    ) -> Option<&'a LanguageFormatterConfig> {
        let original = config.languages.get(id)?.formatter.as_ref();
        let Some(choices) = self.formatters.get(id) else {
            return original;
        };
        let Some(original) = original else {
            let template = choices.values().next()?;
            return file
                .and_then(|f| {
                    choices.get(&crate::formatter::workspace_root(f, &template.root_markers))
                })
                .or_else(|| choices.get(Path::new("")));
        };
        if let Some(file) = file {
            let root = crate::formatter::workspace_root(file, &original.root_markers);
            if crate::formatter::project_command(&original.command, &root).is_some() {
                return Some(original);
            }
            if let Some(selected) = choices.get(&root) {
                return Some(selected);
            }
        }
        Some(choices.get(Path::new("")).unwrap_or(original))
    }
}

impl Store {
    fn launches(&self, key: String) -> impl Iterator<Item = (&Path, &Installation)> {
        self.choices
            .range(key.clone()..)
            .take_while(move |(k, _)| k.starts_with(&key))
            .filter(|(_, choice)| choice.active.valid())
            .map(|(k, choice)| {
                (
                    Path::new(k.split_once(':').map_or("", |(_, root)| root)),
                    &choice.active,
                )
            })
    }
}

pub(crate) fn apply(
    config: &mut Config,
    dir: &Path,
    packages: &[ActivePackage],
    explicit: &HashSet<String>,
) {
    config.package_tools = EffectiveTools {
        explicit: explicit.clone(),
        ..Default::default()
    };
    config.lsp.project_servers.clear();
    config.lsp.profile_servers.clear();
    let Ok(store) = Store::load(dir) else { return };
    if store.choices.is_empty() && store.groups.is_empty() {
        return;
    }
    let mut claimed = HashSet::new();
    for pkg in packages {
        for (id, lang) in &pkg.manifest.languages {
            if !config.package_language_ids.contains(id)
                || !config.languages.contains_key(id)
                || !claimed.insert(id)
            {
                continue;
            }
            if let Some(lsp) = &lang.lsp {
                let name = lsp.server.as_deref().unwrap_or(id);
                if let Some(original) = config
                    .lsp
                    .servers
                    .get(name)
                    .filter(|server| {
                        !explicit.contains(name) && lsp.command.as_ref() == Some(&server.command)
                    })
                    .cloned()
                {
                    for (scope, selected) in store.launches(key(pkg, id, "lsp")) {
                        let mut server = original.clone();
                        server.command = selected.path.to_string_lossy().into_owned();
                        if let Some(home) = &selected.k1_home {
                            server
                                .env
                                .insert("K1_HOME".into(), home.to_string_lossy().into_owned());
                        }
                        if scope.as_os_str().is_empty() {
                            config.lsp.servers.insert(name.to_owned(), server);
                        } else {
                            config
                                .lsp
                                .project_servers
                                .insert(crate::lsp::manager::workspace_key(name, scope), server);
                        }
                    }
                }
            }
            if let Some(format) = &lang.formatter {
                for (scope, selected) in store.launches(key(pkg, id, "formatter")) {
                    config
                        .package_tools
                        .formatters
                        .entry(id.clone())
                        .or_default()
                        .insert(scope.to_owned(), selected.format(format));
                }
            }
        }
    }
    super::profiles::apply(config, packages, &store);
}

/// Cancel the entire worker group, including a running npm or probe.
#[cfg(unix)]
struct ProcessGroup(i32);
#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        use nix::{
            sys::signal::{killpg, Signal},
            unistd::Pid,
        };
        let _ = killpg(Pid::from_raw(self.0), Signal::SIGKILL);
    }
}

async fn worker(request: Value) -> Result<Value> {
    use std::process::Stdio;
    use tokio::{io::AsyncWriteExt, process::Command};
    let exe = crate::utils::find_executable("python3")
        .or_else(|| crate::utils::find_executable("python"))
        .context("Install Python 3.9 or later to download tools or check for updates")?;
    let mut cmd = Command::new(exe);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .args(["-I", "-c", include_str!("tool_installer.py")])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not run the Python tool installer")?;
    #[cfg(unix)]
    let _group = ProcessGroup(child.id().context("Missing installer process")? as i32);
    let mut input = child.stdin.take().context("Missing worker stdin")?;
    input.write_all(&serde_json::to_vec(&request)?).await?;
    drop(input);
    let output = tokio::time::timeout(Duration::from_secs(420), child.wait_with_output()).await??;
    ensure!(
        output.status.success(),
        "{}",
        super::clean(String::from_utf8_lossy(&output.stderr).trim())
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub async fn check_updates(tool: &mut Tool) -> Result<()> {
    let Some(mut request) = tool.check_source() else {
        return Ok(());
    };
    let key = hash(&request);
    request["action"] = json!("check");
    let response = worker(request).await?;
    let latest = response["version"]
        .as_str()
        .context("No upstream version")?
        .to_owned();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    Store::modify(&tool.context.dir, |store| {
        store.upstream.insert(key, (latest.clone(), now));
        Ok(())
    })?;
    tool.latest = Some(latest);
    tool.upstream_checked_at = Some(now);
    Ok(())
}

impl Tool {
    pub(super) fn directory(&self) -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|d| d.join("red"))
            .unwrap_or_else(|| self.context.dir.clone())
            .join("language-tools")
    }

    pub(super) fn unchanged(&self) -> Result<()> {
        if self.context.builtin {
            ensure!(
                super::profiles::builtin_snapshot(&self.context.dir) == self.context.snapshot,
                "Rust configuration changed. Review again."
            );
            return Ok(());
        }
        let manager = crate::plugin::package::PluginPackageManager::new(&self.context.dir);
        let current = manager
            .active_packages()?
            .into_iter()
            .find(|p| p.manifest.plugin.id.as_str() == self.package)
            .context("Package no longer active")?;
        ensure!(
            current.manifest.languages.contains_key(&self.language)
                && scoped(
                    &key(&current, &self.language, &self.role),
                    self.project.as_deref()
                ) == self.context.key
                && snapshot(
                    &current,
                    &self.context.dir,
                    super::recipe::metadata(&current.root)
                        .ok()
                        .flatten()
                        .as_ref()
                ) == self.context.snapshot,
            "Package or configuration changed. Review the tool again."
        );
        Ok(())
    }

    pub(super) fn publish(&self, next: Option<Installation>, latest: bool) -> Result<()> {
        Store::modify(&self.context.dir, |store| {
            self.unchanged()?;
            let old = store.choices.remove(&self.context.key);
            ensure!(
                old == self.context.choice,
                "Tool selection changed. Review it again."
            );
            if let Some(active) = next {
                ensure!(active.valid(), "Selected tool is missing or changed");
                let previous = old.map(|c| c.active);
                store.choices.insert(
                    self.context.key.clone(),
                    Choice {
                        active,
                        previous,
                        latest,
                    },
                );
            }
            Ok(())
        })
    }

    pub(super) fn artifact_key(&self, release: &Release) -> String {
        hash(&json!([
            release,
            self.command,
            self.role,
            self.context.args,
            crate::grammar::host_target()
        ]))
    }

    pub(super) async fn prepare(&self, latest: bool) -> Result<Prepared> {
        let recipe = self.context.recipe.as_ref().context("No tool recipe")?;
        let release = recipe.select(latest).context("No compatible artifact")?;
        let id = self.artifact_key(release);
        let base = std::path::absolute(self.directory())?;
        crate::private_storage::ensure_private_directory(&base, "language tools")?;
        let _lock = WorkspaceLock::try_acquire(&base.join(format!("{id}.lock")))?
            .context("Another installation of this artifact is running")?;
        let store = Store::load(&self.context.dir)?;
        let choices = store
            .choices
            .values()
            .flat_map(|choice| std::iter::once(&choice.active).chain(choice.previous.iter()));
        let profiles = store
            .groups
            .values()
            .flat_map(super::profiles::Saved::installations);
        for candidate in choices.chain(profiles) {
            if candidate.artifact.as_ref() == Some(&id) && candidate.valid() {
                return Ok(Prepared {
                    installation: candidate.clone(),
                    stage: None,
                    _lock,
                });
            }
        }
        let stage = tempfile::Builder::new()
            .prefix("install-")
            .tempdir_in(&base)?;
        let response = worker(json!({
            "action":"install","directory":stage.path(),"method":recipe.method,"role":self.role,
            "language":self.language,"command":self.command,"args":self.context.args,
            "version":release.version,"target":release.target(),"package":release.package,
            "integrity":release.integrity,"plugins":release.plugins,
        }))
        .await?;
        let join = |name: &str| -> Result<PathBuf> {
            ensure!(super::recipe::relative(name), "Unsafe tool location");
            let path = stage.path().join(name);
            ensure!(
                path.canonicalize()?
                    .starts_with(stage.path().canonicalize()?),
                "Tool leaves installation"
            );
            Ok(path)
        };
        let path = join(
            response["executable"]
                .as_str()
                .context("No executable returned")?,
        )?;
        let k1_home = response["k1_home"].as_str().map(join).transpose()?;
        let entries: BTreeMap<String, String> =
            serde_json::from_value(response["plugins"].clone())?;
        let plugins = entries
            .into_iter()
            .map(|(name, path)| Ok((name, join(&path)?)))
            .collect::<Result<_>>()?;
        let required = release
            .target()
            .into_iter()
            .flat_map(|t| &t.required_paths)
            .map(|p| join(p))
            .collect::<Result<_>>()?;
        let hashes: BTreeMap<String, String> =
            serde_json::from_value(response.get("hashes").cloned().unwrap_or_else(|| json!({})))?;
        let installed = Installation {
            hashes: hashes
                .into_iter()
                .map(|(p, h)| Ok((join(&p)?, h)))
                .collect::<Result<_>>()?,
            sha256: response["sha256"]
                .as_str()
                .context("No integrity receipt")?
                .to_owned(),
            path,
            version: Some(release.version.clone()),
            artifact: Some(id),
            k1_home,
            plugins,
            required,
        };
        // Only the selection file makes a directory live. Cancellation before
        // this point discards the whole staging directory.
        Ok(Prepared {
            installation: installed,
            stage: Some(stage),
            _lock,
        })
    }
}

pub(super) struct Prepared {
    pub installation: Installation,
    stage: Option<tempfile::TempDir>,
    _lock: WorkspaceLock,
}

impl Prepared {
    pub fn keep(self) {
        if let Some(stage) = self.stage {
            let _ = stage.keep();
        }
    }
}

pub(super) fn snapshot(pkg: &ActivePackage, dir: &Path, recipe: Option<&toml::Value>) -> String {
    hash(&json!([
        pkg.source,
        pkg.root,
        pkg.manifest,
        recipe,
        digest(&dir.join("config.toml")).ok()
    ]))
}

pub async fn change(tool: &Tool, action: Change) -> Result<()> {
    ensure!(
        tool.change_summary(&action).is_some(),
        "Tool action is unavailable"
    );
    tool.unchanged()?;
    if !tool.profiles.is_empty() {
        return super::profiles::change(tool, action, None).await;
    }
    match action {
        Change::Profile { .. } => anyhow::bail!("No language profiles"),
        Change::Install { latest } => {
            let prepared = tool.prepare(latest).await?;
            tool.publish(Some(prepared.installation.clone()), latest)?;
            prepared.keep();
            Ok(())
        }
        Change::Forget => tool.publish(None, false),
        Change::Rollback => {
            let previous = tool
                .context
                .choice
                .as_ref()
                .and_then(|c| c.previous.clone())
                .context("No previous installation")?;
            tool.publish(Some(previous), false)
        }
        Change::Locate(path) => {
            tool.publish(Some(Installation::external(path, &tool.command)?), false)
        }
    }
}
