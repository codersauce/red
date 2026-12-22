//! Offline discovery. Reading metadata must never run a candidate.
use super::{recipe::Recipe, store::digest};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

fn home() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

pub(super) fn k1_home(path: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().ok()?;
    canonical
        .ancestors()
        .skip(1)
        .take(2)
        .find(|p| p.join("modules/core").is_dir())
        .map(Path::to_owned)
}

pub(super) fn candidates(command: &str) -> Vec<PathBuf> {
    if !super::recipe::relative(command) || command.contains('/') {
        return vec![];
    }
    let mut dirs = vec![];
    if let Some(home) = home() {
        for suffix in [
            ".local/bin",
            ".cargo/bin",
            "go/bin",
            ".dotnet/tools",
            ".npm-global/bin",
            ".k1/bin",
        ] {
            dirs.push(home.join(suffix));
        }
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    if command == "k1lsp" {
        let mut homes = vec![];
        if let Some(p) = env::var_os("K1_HOME") {
            homes.push(p.into());
        }
        if let Some(exe) = crate::utils::find_executable("k1").and_then(|p| p.canonicalize().ok()) {
            if let Some(bin) = exe.parent() {
                dirs.push(bin.to_owned());
                if bin.ends_with("k1") {
                    homes.push(bin.to_owned());
                }
            }
        }
        homes.extend(["/opt/homebrew/share/k1", "/usr/local/share/k1"].map(PathBuf::from));
        for base in homes {
            dirs.push(base.clone());
            dirs.push(base.join("bin"));
            if let Ok(entries) = fs::read_dir(base) {
                dirs.extend(entries.flatten().take(64).map(|e| e.path().join("bin")));
            }
        }
    }
    let mut paths = dirs
        .into_iter()
        .filter_map(|d| {
            crate::utils::find_executable_with_path(command, d.to_str())
                .and_then(|p| p.canonicalize().ok())
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    paths
}

fn metadata_version(directory: &Path, name: &str) -> Option<String> {
    let path = directory.join("package.json");
    if !path.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let json: serde_json::Value = serde_json::from_reader(file.take(1 << 20)).ok()?;
    if json["name"] != name {
        return None;
    }
    let version = json["version"].as_str()?;
    semver::Version::parse(version).ok()?;
    Some(version.to_owned())
}

pub(super) fn version(path: &Path, recipe: &Recipe) -> Option<String> {
    if recipe.method == "npm" {
        let real = path.canonicalize().ok()?;
        return real
            .ancestors()
            .skip(1)
            .take(6)
            .find_map(|d| metadata_version(d, &recipe.recommended.package));
    }
    if !recipe
        .versions()
        .any(|r| r.target().is_some_and(|t| t.executable_sha256.is_some()))
    {
        return None;
    }
    archive_version(&digest(path).ok()?, recipe)
}

fn archive_version(actual: &str, recipe: &Recipe) -> Option<String> {
    let mut matching = recipe.versions().filter(|r| {
        r.target()
            .and_then(|t| t.executable_sha256.as_ref())
            .is_some_and(|hash| hash.eq_ignore_ascii_case(actual))
    });
    let version = &matching.next()?.version;
    matching.next().is_none().then(|| version.clone())
}

pub(super) fn missing_component(
    path: &Path,
    command: &str,
    args: &[String],
    project: Option<&Path>,
    k1: Option<&Path>,
) -> Option<String> {
    if command == "k1lsp" {
        let dir = k1
            .map(Path::to_owned)
            .or_else(|| env::var_os("K1_HOME").map(PathBuf::from))
            .or_else(|| k1_home(path));
        for required in ["modules/core", "modules/std"] {
            if !dir.as_ref().is_some_and(|d| d.join(required).is_dir()) {
                return Some(required.into());
            }
        }
    }
    if command == "prettier" {
        for plugin in args.iter().filter_map(|a| a.strip_prefix("--plugin=")) {
            if Path::new(plugin).is_absolute() && Path::new(plugin).is_file() {
                continue;
            }
            if let Some(cwd) = project {
                if super::recipe::relative(plugin)
                    && !cwd.ancestors().any(|p| {
                        p.join("node_modules")
                            .join(plugin)
                            .join("package.json")
                            .is_file()
                    })
                {
                    return Some(plugin.into());
                }
            }
        }
    }
    None
}

/// Called once on startup failure, never from the renderer. Only an absent
/// package default can be repaired by suggesting an alternative executable.
pub(crate) fn setup_hint(config: &crate::config::Config, key: &str) -> Option<(String, bool)> {
    let server = crate::lsp::manager::launch_config(&config.lsp, key)?;
    let (name, _) = key.split_once(':')?;
    if !config.lsp.enabled
        || config.package_tools.explicit.contains(name)
        || crate::utils::find_executable_with_path(
            &server.command,
            server.env.get("PATH").map(String::as_str),
        )
        .is_some()
    {
        return None;
    }
    let mut matches = config.package_language_ids.iter().filter(|id| {
        config
            .languages
            .get(*id)
            .and_then(|l| l.lsp.as_ref())
            .is_some_and(|l| {
                l.server.as_deref().unwrap_or(id) == name
                    && l.command.as_ref() == Some(&server.command)
            })
    });
    let id = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let found = candidates(&server.command)
        .iter()
        .any(|p| complete(p, &server.command));
    Some((id.clone(), found))
}

fn complete(path: &Path, command: &str) -> bool {
    if command != "k1lsp" {
        return true;
    }
    k1_home(path).is_some_and(|root| root.join("modules/std").is_dir())
}

/// Keep the exact executable reviewed by the user. A path discovered again
/// after confirmation could point to different bytes.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub path: PathBuf,
    pub version: Option<String>,
    pub(super) installation: super::store::Installation,
}

impl super::Tool {
    pub(crate) fn setup_candidates(&self) -> Vec<Candidate> {
        self.candidates
            .iter()
            .filter(|p| complete(p, &self.command))
            .filter_map(|p| {
                let installation =
                    super::store::Installation::external(p.clone(), &self.command).ok()?;
                let version = self.context.recipe.as_ref().and_then(|r| {
                    if r.method == "archive" {
                        archive_version(&installation.sha256, r)
                    } else {
                        version(p, r)
                    }
                });
                Some(Candidate {
                    path: p.clone(),
                    version,
                    installation,
                })
            })
            .collect()
    }

    pub(crate) async fn use_candidate(&self, candidate: &Candidate) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.can_locate
                && self.can_enable_directly(&candidate.path)
                && self.candidates.contains(&candidate.path)
                && complete(&candidate.path, &self.command),
            "Server selection changed. Reopen setup."
        );
        if self.profiles.is_empty() {
            self.publish(Some(candidate.installation.clone()), false)
        } else {
            super::profiles::change(
                self,
                super::Change::Locate(candidate.path.clone()),
                Some(&candidate.installation),
            )
            .await
        }
    }
}
