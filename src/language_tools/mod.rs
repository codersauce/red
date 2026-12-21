//! Pack tools are optional. Diagnosis is offline and has no installation or
//! execution side effects. Reviewed offers bind changes to a package snapshot.
mod discovery;
pub(crate) use discovery::{setup_hint, Candidate};
mod profiles;
mod rustup;
pub use profiles::Profile;
mod recipe;
mod store;
#[cfg(test)]
mod tests;

use std::{
    cmp::Ordering,
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    config::{Config, FormattingProvider},
    formatter,
    plugin::package::PluginPackageManager,
    utils,
};
use recipe::Recipe;
pub(crate) use store::apply;
pub use store::{change, check_updates, EffectiveTools};
use store::{Choice, Store};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Install {
        latest: bool,
    },
    Profile {
        name: String,
        optional: Vec<String>,
        update: bool,
        latest: bool,
    },
    Locate(PathBuf),
    Forget,
    Rollback,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Context {
    dir: PathBuf,
    key: String,
    snapshot: String,
    args: Vec<String>,
    choice: Option<Choice>,
    recipe: Option<Recipe>,
    builtin: bool,
    group: Option<profiles::Saved>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Tool {
    pub package: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_profile: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<Profile>,
    pub language: String,
    pub role: String,
    pub command: String,
    pub status: String,
    pub source: String,
    pub origin: String,
    pub project: Option<PathBuf>,
    pub path: Option<PathBuf>,
    pub installed: Option<String>,
    pub recommended: Option<String>,
    pub compatible: Option<String>,
    pub latest: Option<String>,
    pub upstream_checked_at: Option<u64>,
    pub instructions: Option<String>,
    pub candidates: Vec<PathBuf>,
    pub has_upstream: bool,
    #[serde(skip)]
    pub(crate) warnings: bool,
    pub can_locate: bool,
    pub can_forget: bool,
    pub can_rollback: bool,
    #[serde(skip)]
    context: Box<Context>,
}

fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl Tool {
    pub(crate) fn check_source(&self) -> Option<Value> {
        let recipe = self.context.recipe.as_ref()?;
        if let Some(remote) = &recipe.upstream {
            return Some(json!(remote));
        }
        (recipe.method == "npm").then(|| json!({"package":recipe.recommended.package}))
    }

    fn scope(&self) -> String {
        self.project
            .as_ref()
            .map(|p| format!("project {}", clean(&p.display().to_string())))
            .unwrap_or_else(|| "this profile".into())
    }

    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} {} · {} · {} ({})",
            self.language,
            self.role,
            self.command,
            self.status.replace('_', " "),
            self.source
        );
        if let Some(p) = &self.path {
            text.push_str(&format!(" · {}", p.display()));
        }
        if let Some(v) = &self.installed {
            text.push_str(&format!(" · installed {v}"));
        }
        if let Some(v) = &self.recommended {
            text.push_str(&format!(" · pack {v}"));
        }
        if let Some(v) = &self.compatible {
            if self.compatible != self.recommended {
                text.push_str(&format!(" · latest compatible {v}"));
            }
        }
        if let (Some(v), Some(recipe)) = (&self.latest, &self.context.recipe) {
            text.push_str(&format!(" · upstream {v}"));
            if !recipe
                .versions()
                .any(|r| recipe.compare(&r.version, v) == Some(Ordering::Equal))
            {
                text.push_str(" (not in pack)");
            }
            if let Some(t) = self
                .upstream_checked_at
                .and_then(|s| chrono::DateTime::from_timestamp(s as i64, 0))
            {
                text.push_str(&format!(" · checked {} UTC", t.format("%Y-%m-%d %H:%M")));
            }
        }
        if let Some(profile) = &self.active_profile {
            text.push_str(&format!(" · profile {profile}"));
        }
        if self.project.is_some() {
            text.push_str(&format!(" · {}", self.scope()));
        }
        clean(&text)
    }

    pub fn offer(&self, latest: bool) -> Option<String> {
        if !self.profiles.is_empty() {
            return None;
        }
        if !self.can_locate {
            return None;
        }
        let recipe = self.context.recipe.as_ref()?;
        let r = recipe.select(latest)?;
        let compare = self
            .installed
            .as_ref()
            .and_then(|v| recipe.compare(v, &r.version));
        let repair = matches!(self.status.as_str(), "altered" | "component_missing");
        if !repair && compare == Some(Ordering::Equal) {
            return None;
        }
        let operation = if repair {
            "Repair"
        } else {
            match compare {
                Some(Ordering::Less) => "Upgrade",
                Some(Ordering::Greater) => "Switch to older version",
                _ => "Install",
            }
        };
        let source = if recipe.method == "archive" {
            let t = r.target()?;
            format!("{} · SHA-256 {} · {}", t.url, t.sha256, t.executable)
        } else {
            let mut packages = vec![format!("{}@{}", r.package, r.version)];
            packages.extend(
                r.plugins
                    .iter()
                    .map(|p| format!("{}@{}", p.package, p.version)),
            );
            format!(
                "{} · {} · lifecycle scripts disabled",
                if std::env::var_os("RED_NPM_REGISTRY").is_some() {
                    "npm mirror (RED_NPM_REGISTRY)"
                } else {
                    "registry.npmjs.org"
                },
                packages.join(", ")
            )
        };
        Some(format!("{} {} {} → {} for {} ({}, {})\n{}\nDestination: {}\nRed will run the tool to test it. External installations stay unchanged.",
            operation,clean(&self.command),self.installed.as_deref().map(clean).unwrap_or_else(||"unknown".into()),
            clean(&r.version),clean(&self.package),clean(&self.origin),self.scope(),clean(&source),clean(&self.directory().display().to_string())))
    }

    pub fn change_summary(&self, action: &Change) -> Option<String> {
        if !self.profiles.is_empty() {
            return self.profile_review(action).ok();
        }
        let action = match action {
            Change::Install { latest } => return self.offer(*latest),
            Change::Forget if self.can_forget => "Forget the saved tool selection".into(),
            Change::Rollback if self.can_rollback => {
                let previous = self.context.choice.as_ref()?.previous.as_ref()?;
                format!(
                    "Use previous installation {} at {}",
                    previous.version.as_deref().unwrap_or(""),
                    previous.path.display()
                )
            }
            Change::Locate(path) if self.can_locate => {
                format!("Use {}", std::path::absolute(path).ok()?.display())
            }
            _ => return None,
        };
        Some(clean(&format!(
            "{action} for {} {} ({}, {})",
            self.language,
            self.role,
            self.origin,
            self.scope()
        )))
    }
}

/// Inspect the same server and project-local formatter routes the editor uses.
/// Never load or execute a candidate to learn its version.
pub fn inspect(config_dir: &Path, config: &Config, file: Option<&Path>) -> Result<Vec<Tool>> {
    reports(config_dir, config, file, false, "")
}

/// CLI changes with --file apply to the same project root as the running tool.
pub fn inspect_scoped(
    config_dir: &Path,
    config: &Config,
    file: Option<&Path>,
) -> Result<Vec<Tool>> {
    reports(config_dir, config, file, true, "")
}

pub(crate) fn reports(
    config_dir: &Path,
    config: &Config,
    file: Option<&Path>,
    scoped: bool,
    group: &str,
) -> Result<Vec<Tool>> {
    let store = Store::load(config_dir)?;
    let mut reports = Vec::new();
    let mut seen = BTreeSet::new();
    let file = file.map(std::path::absolute).transpose()?;
    let mut packages = PluginPackageManager::new(config_dir).inventory()?;
    packages.sort_by(|(a, _), (b, _)| a.id.as_str().cmp(b.id.as_str()));
    for (installed, manifest) in packages {
        if !installed.has_languages || installed.is_legacy_python_pack() {
            continue;
        }
        let enabled = installed.enabled
            && installed.compatible
            && !config
                .disabled_plugins
                .iter()
                .any(|s| s == installed.id.as_str());
        let pkg = crate::plugin::package::ActivePackage {
            root: installed.package_root,
            source: installed.source,
            manifest,
        };
        let meta = recipe::metadata(&pkg.root);
        let snapshot = store::snapshot(
            &pkg,
            config_dir,
            meta.as_ref().ok().and_then(Option::as_ref),
        );
        for (id, lang) in &pkg.manifest.languages {
            let effective =
                enabled && seen.insert(id.clone()) && config.package_language_ids.contains(id);
            // Avoid hashing unrelated installed tools to open a focused prompt.
            if !(group.is_empty() || id == group || pkg.manifest.plugin.id.as_str() == group) {
                continue;
            }
            for role in ["lsp", "formatter"] {
                let mut overridden = !effective;
                let mut project = None;
                let mut local = false;
                let mut k1 = None;
                let (command, args, path, disabled, default) = if role == "lsp" {
                    let Some(lsp) = &lang.lsp else { continue };
                    let name = lsp.server.as_deref().unwrap_or(id);
                    let default = lsp.command.as_deref().unwrap_or(name);
                    overridden |=
                        config.package_tools.explicit.contains(name) || lsp.command.is_none();
                    let server = config.lsp.servers.get(name);
                    if let (Some(f), Some(server)) = (file.as_ref(), server) {
                        project = Some(crate::lsp::manager::marker_workspace_root(
                            f.parent().unwrap_or(f),
                            server,
                        ));
                    }
                    let server = project
                        .as_ref()
                        .and_then(|root| {
                            config
                                .lsp
                                .project_servers
                                .get(&crate::lsp::manager::workspace_key(name, root))
                        })
                        .or(server);
                    let (cmd, args, env) = match server {
                        Some(server) => (server.command.as_str(), &server.args, &server.env),
                        None => (default, &lsp.args, &lsp.env),
                    };
                    k1 = env.get("K1_HOME").map(PathBuf::from);
                    let path =
                        utils::find_executable_with_path(cmd, env.get("PATH").map(String::as_str));
                    (cmd, args, path, !config.lsp.enabled, default)
                } else {
                    let Some(original) = &lang.formatter else {
                        continue;
                    };
                    let format = config
                        .package_tools
                        .formatter(config, id, file.as_deref())
                        .unwrap_or(original);
                    project = file
                        .as_ref()
                        .map(|f| formatter::workspace_root(f, &format.root_markers));
                    let path = if let Some(root) = &project {
                        local = formatter::project_command(&format.command, root).is_some();
                        formatter::resolve_command(&format.command, root)
                    } else {
                        utils::find_executable(&format.command)
                    };
                    (
                        format.command.as_str(),
                        &format.args,
                        path,
                        config.formatting.provider == FormattingProvider::Lsp,
                        original.command.as_str(),
                    )
                };
                let disabled = disabled || !enabled;
                let base = store::key(&pkg, id, role);
                let project_key = store::scoped(&base, project.as_deref());
                let scope = project
                    .as_ref()
                    .filter(|_| {
                        scoped
                            || store.choices.contains_key(&project_key)
                            || store.groups.contains_key(&project_key)
                    })
                    .cloned();
                let key = store::scoped(&base, scope.as_deref());
                let choice = store.choices.get(&key);
                let active = choice.or_else(|| store.choices.get(&base));
                let selected = active.map(|c| &c.active);
                let intact = selected.is_some_and(|s| s.valid());
                let mut notes = vec![];
                let recipe = match &meta {
                    Ok(Some(data)) => match Recipe::parse(data, id, role) {
                        Ok(value) => value,
                        Err(e) => {
                            notes.push(format!("Ignoring red-tools.toml: {e}"));
                            None
                        }
                    },
                    Ok(None) => None,
                    Err(e) => {
                        notes.push(format!("Ignoring red-tools.toml: {e}"));
                        None
                    }
                };
                if let Some(r) = &recipe {
                    if let Some(text) = &r.instructions {
                        notes.push(text.clone());
                    }
                    if !r.components.is_empty() {
                        notes.push(format!("Check components: {}", r.components.join(", ")));
                    }
                    if r.method == "archive" && r.select(true).is_none() {
                        notes.push(format!("No download for {}", crate::grammar::host_target()));
                    }
                }
                let can_locate = !disabled && !overridden && !local;
                let candidates = if can_locate && path.is_none() {
                    discovery::candidates(default)
                } else {
                    vec![]
                };
                let using =
                    selected.filter(|s| intact && path.as_ref() == Some(&s.path) && !overridden);
                let source = if overridden {
                    "user"
                } else if local {
                    "project"
                } else if let Some(s) = using {
                    if s.artifact.is_some() {
                        "managed"
                    } else {
                        "selected"
                    }
                } else if path.is_some() {
                    "PATH"
                } else {
                    "package"
                };
                let installed = using
                    .and_then(|s| s.version.clone())
                    .or_else(|| discovery::version(path.as_ref()?, recipe.as_ref()?));
                let recommended = recipe
                    .as_ref()
                    .map(|r| r.recommended.version.clone())
                    .filter(|v| !v.is_empty());
                let compatible = recipe
                    .as_ref()
                    .and_then(|r| r.select(true))
                    .map(|r| r.version.clone());
                let expected = if active.is_some_and(|c| c.latest) {
                    compatible.as_ref().or(recommended.as_ref())
                } else {
                    recommended.as_ref()
                };
                let missing = path.as_deref().and_then(|exe| {
                    discovery::missing_component(
                        exe,
                        default,
                        args,
                        project.as_deref(),
                        k1.as_deref(),
                    )
                });
                let status = if disabled {
                    "disabled"
                } else if overridden {
                    notes.push("User configuration takes precedence.".into());
                    "overridden"
                } else if selected.is_some() && !intact && !local {
                    "altered"
                } else if path.is_none() && Path::new(command).is_file() {
                    "permission_denied"
                } else if path.is_none() {
                    if candidates.is_empty() {
                        "missing"
                    } else {
                        "outside_path"
                    }
                } else if let Some(name) = missing {
                    notes.push(format!("Missing component: {name}."));
                    "component_missing"
                } else if let (Some(recipe), Some(v), Some(want)) = (&recipe, &installed, expected)
                {
                    version_status(recipe, v, want)
                } else if recipe.is_some() {
                    "unverified"
                } else {
                    "found"
                };
                // Keep original launch arguments for new installations even when
                // the effective formatter already points to managed plugin files.
                let original_args = if role == "lsp" {
                    lang.lsp.as_ref().map(|l| &l.args)
                } else {
                    lang.formatter.as_ref().map(|f| &f.args)
                };
                let mut report = Tool {
                    package: pkg.manifest.plugin.id.to_string(),
                    profiles: Vec::new(),
                    active_profile: None,
                    language: id.clone(),
                    role: role.into(),
                    command: if overridden {
                        command.into()
                    } else {
                        default.into()
                    },
                    path,
                    source: source.into(),
                    origin: store::origin(&pkg),
                    project: scope,
                    status: status.into(),
                    installed,
                    recommended,
                    compatible,
                    latest: None,
                    upstream_checked_at: None,
                    has_upstream: false,
                    warnings: false,
                    instructions: (!notes.is_empty()).then(|| clean(&notes.join(" "))),
                    candidates,
                    can_locate,
                    can_forget: choice.is_some(),
                    can_rollback: can_locate
                        && choice
                            .and_then(|c| c.previous.as_ref())
                            .is_some_and(|i| i.valid()),
                    context: Box::new(Context {
                        dir: config_dir.to_owned(),
                        builtin: false,
                        group: None,
                        key,
                        snapshot: snapshot.clone(),
                        args: original_args.cloned().unwrap_or_default(),
                        recipe,
                        choice: choice.cloned(),
                    }),
                };
                if role == "lsp" {
                    if let Ok(Some(meta)) = &meta {
                        profiles::attach(
                            &mut report,
                            meta,
                            config,
                            &store,
                            &base,
                            file.as_deref(),
                            lang.lsp.as_ref(),
                        );
                    }
                }
                reports.push(report);
            }
        }
    }
    if matches!(group, "" | "rust" | "builtin-rust") && !seen.contains("rust") {
        if let Some(rust) = profiles::builtin(config_dir, config, &store, file.as_deref(), scoped) {
            reports.push(rust);
        }
    }
    for report in &mut reports {
        if let Some(src) = report.check_source() {
            report.has_upstream = true;
            if let Some((v, t)) = store.upstream.get(&store::hash(&src)) {
                report.latest = Some(v.clone());
                report.upstream_checked_at = Some(*t);
            }
        }
    }
    reports.sort_by(|a, b| {
        (&a.package, &a.language, &a.role).cmp(&(&b.package, &b.language, &b.role))
    });
    Ok(reports)
}

fn version_status(recipe: &Recipe, v: &str, want: &str) -> &'static str {
    match recipe.compare(v, want) {
        Some(Ordering::Equal) => "up_to_date",
        Some(Ordering::Less) => "upgrade_available",
        Some(Ordering::Greater) => "newer",
        None => "different",
    }
}
