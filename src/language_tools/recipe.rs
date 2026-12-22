//! Optional, pack-owned data. A bad or newer recipe never disables a language.
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Component, Path},
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::grammar::host_target;

pub(super) fn metadata(root: &Path) -> Result<Option<toml::Value>> {
    let path = root.join("red-tools.toml");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => ensure!(other?.is_file(), "red-tools.toml must be a regular file"),
    }
    let mut data = String::new();
    fs::File::open(path)?
        .take(262145)
        .read_to_string(&mut data)?;
    ensure!(data.len() <= 262144, "oversized red-tools.toml");
    let value: toml::Value = toml::from_str(&data).context("invalid red-tools.toml")?;
    ensure!(
        value
            .get("schema_version")
            .and_then(toml::Value::as_integer)
            .is_some_and(|v| matches!(v, 1 | 2)),
        "unsupported red-tools.toml version"
    );
    ensure!(
        value.get("languages").is_some_and(toml::Value::is_table),
        "missing tool definitions"
    );
    Ok(Some(value))
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Recipe {
    pub method: String,
    pub version_scheme: String,
    pub instructions: Option<String>,
    pub upstream: Option<Upstream>,
    pub components: Vec<String>,
    pub releases: Vec<Release>,
    #[serde(flatten)]
    pub recommended: Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Upstream {
    pub github: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Release {
    pub version: String,
    pub targets: BTreeMap<String, Target>,
    pub package: String,
    pub integrity: String,
    pub plugins: Vec<Dependency>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dependency {
    pub package: String,
    pub integrity: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub url: String,
    pub sha256: String,
    pub executable: String,
    pub executable_sha256: Option<String>,
    pub k1_home: Option<String>,
    #[serde(default)]
    pub required_paths: Vec<String>,
}

pub(super) fn relative(text: &str) -> bool {
    !text.is_empty()
        && !text.contains([':', '\\'])
        && !text.chars().any(char::is_control)
        && Path::new(text)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_npm(name: &str, version: &str, integrity: &str) -> bool {
    use base64::Engine;
    let atom = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    };
    let named = if let Some(scope) = name.strip_prefix('@') {
        scope
            .split_once('/')
            .is_some_and(|(s, n)| atom(s) && atom(n))
    } else {
        atom(name)
    };
    named
        && semver::Version::parse(version).is_ok_and(|v| v.pre.is_empty() && v.build.is_empty())
        && integrity.strip_prefix("sha512-").is_some_and(|v| {
            base64::engine::general_purpose::STANDARD
                .decode(v)
                .is_ok_and(|d| d.len() == 64)
        })
}

impl Release {
    pub fn target(&self) -> Option<&Target> {
        self.targets.get(host_target())
    }

    fn available(&self, method: &str) -> bool {
        if self.version.is_empty()
            || self.version.len() > 96
            || self.version.chars().any(char::is_control)
        {
            return false;
        }
        match method {
            "archive" => self.target().is_some_and(|t| {
                t.url.starts_with("https://github.com/")
                    && t.url.contains("/releases/download/")
                    && t.url.ends_with(".tar.gz")
                    && valid_digest(&t.sha256)
                    && t.executable_sha256.as_deref().is_none_or(valid_digest)
                    && relative(&t.executable)
                    && t.k1_home.as_deref().is_none_or(relative)
                    && t.required_paths.iter().all(|p| relative(p))
            }),
            "npm" => {
                valid_npm(&self.package, &self.version, &self.integrity)
                    && self
                        .plugins
                        .iter()
                        .all(|p| valid_npm(&p.package, &p.version, &p.integrity))
            }
            _ => false,
        }
    }
}

fn numeric(value: &str) -> Option<Vec<u64>> {
    value
        .split('.')
        .map(|part| {
            if part.bytes().all(|c| c.is_ascii_digit()) {
                part.parse().ok()
            } else {
                None
            }
        })
        .collect()
}

impl Recipe {
    pub fn parse(meta: &toml::Value, id: &str, role: &str) -> Result<Option<Self>> {
        let Some(entry) = meta
            .get("languages")
            .and_then(|l| l.get(id))
            .and_then(|r| r.get(role))
        else {
            return Ok(None);
        };
        Self::from_value(entry).map(Some)
    }

    pub(super) fn from_value(entry: &toml::Value) -> Result<Self> {
        let recipe: Self = entry
            .clone()
            .try_into()
            .context("invalid tool definition")?;
        ensure!(
            matches!(recipe.method.as_str(), "archive" | "npm" | "manual"),
            "unsupported installation method"
        );
        ensure!(
            matches!(
                recipe.version_scheme.as_str(),
                "numeric" | "semver" | "opaque" | ""
            ),
            "unknown version scheme"
        );
        ensure!(recipe.releases.len() <= 64, "too many releases");
        let mut versions = std::collections::HashSet::new();
        for release in recipe.versions() {
            ensure!(versions.insert(&release.version), "ambiguous version");
            ensure!(
                recipe.method == "manual"
                    || recipe.method == "archive" && release.target().is_none()
                    || release.available(&recipe.method),
                "invalid installation data"
            );
        }
        Ok(recipe)
    }

    pub fn compare(&self, a: &str, b: &str) -> Option<Ordering> {
        if a == b {
            return Some(Ordering::Equal);
        }
        let a = a.strip_prefix('v').unwrap_or(a);
        let b = b.strip_prefix('v').unwrap_or(b);
        match self.version_scheme.as_str() {
            "numeric" => Some(numeric(a)?.cmp(&numeric(b)?)),
            "semver" => Some(
                semver::Version::parse(a)
                    .ok()?
                    .cmp_precedence(&semver::Version::parse(b).ok()?),
            ),
            _ => None,
        }
    }

    pub fn versions(&self) -> impl Iterator<Item = &Release> {
        std::iter::once(&self.recommended).chain(&self.releases)
    }

    pub fn select(&self, latest: bool) -> Option<&Release> {
        if !latest {
            return self
                .recommended
                .available(&self.method)
                .then_some(&self.recommended);
        }
        let mut best = None;
        for candidate in self.versions().filter(|r| r.available(&self.method)) {
            let v = candidate
                .version
                .strip_prefix('v')
                .unwrap_or(&candidate.version);
            let stable = match self.version_scheme.as_str() {
                "semver" => semver::Version::parse(v).is_ok_and(|v| v.pre.is_empty()),
                "numeric" => numeric(v).is_some(),
                _ => candidate == &self.recommended,
            };
            if stable
                && best.is_none_or(|current: &Release| {
                    self.compare(&candidate.version, &current.version) == Some(Ordering::Greater)
                })
            {
                best = Some(candidate);
            }
        }
        best
    }
}
