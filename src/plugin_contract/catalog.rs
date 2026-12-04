//! Portable package identities and release descriptors.

use anyhow::Result;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, path::PathBuf};

pub(crate) fn validate_release_url(url: &str, label: &str) -> Result<()> {
    anyhow::ensure!(
        url.starts_with("https://github.com/") || url.starts_with("https://api.github.com/"),
        "{label} artifacts must use a GitHub HTTPS URL"
    );
    Ok(())
}

pub(crate) fn validate_repository(repository: &str, label: &str) -> Result<()> {
    let parts = repository.split('/').collect::<Vec<_>>();
    anyhow::ensure!(
        parts.len() == 2
            && parts.iter().all(|part| {
                !part.is_empty()
                    && !matches!(*part, "." | "..")
                    && part.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            }),
        "{label} must be `owner/repository`"
    );
    Ok(())
}

pub(crate) fn validate_relative_path(path: &std::path::Path, label: &str) -> Result<()> {
    anyhow::ensure!(!path.as_os_str().is_empty(), "{label} path is empty");
    anyhow::ensure!(!path.is_absolute(), "{label} path must be package-relative");
    anyhow::ensure!(
        path.components()
            .all(|component| matches!(component, std::path::Component::Normal(_))),
        "{label} path contains an unsafe component: {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

/// A parsed and validated stable plugin identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct PluginId(String);

impl PluginId {
    /// Parses an identifier accepted in manifests and lifecycle commands.
    pub fn parse(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        anyhow::ensure!(
            value.len() <= 64 && valid_identifier(&value),
            "plugin id must contain only lowercase ASCII letters, digits, `-`, or `_`"
        );
        Ok(Self(value))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for PluginId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Catalog review tier displayed to users without implying native-code trust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogTier {
    Official,
    Curated,
}

impl CatalogTier {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Official => "Official",
            Self::Curated => "Curated",
        }
    }
}

/// One independently versioned language package in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogPackage {
    pub id: PluginId,
    pub name: String,
    pub version: Version,
    pub red_api: VersionReq,
    pub description: String,
    pub repository: String,
    pub source_path: PathBuf,
    pub resolved_commit: String,
    pub license: String,
    pub tier: CatalogTier,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub requirements: Vec<CatalogRequirement>,
    #[serde(default)]
    pub artifacts: BTreeMap<String, CatalogArtifact>,
}

/// External command needed for optional or complete language intelligence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRequirement {
    pub command: String,
    pub purpose: String,
    #[serde(default)]
    pub optional: bool,
}

/// Immutable package bundle for one Red host target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogArtifact {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// Native grammar digests keyed by language id.
    #[serde(default)]
    pub grammars: BTreeMap<String, String>,
}

#[test]
fn plugin_identifiers_validate_the_same_way_on_disk_and_in_commands() {
    for spelling in [
        "git",
        "my-plugin_7",
        "",
        "UpperCase",
        "two words",
        &"x".repeat(65),
    ] {
        let wire = serde_json::to_string(spelling).unwrap();
        assert_eq!(
            serde_json::from_str::<PluginId>(&wire).ok(),
            PluginId::parse(spelling).ok()
        );
    }
}
