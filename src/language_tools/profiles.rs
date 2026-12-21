//! Named alternatives and their dependency graphs. The default route remains
//! in the ordinary manifest so older editors never need to understand profiles.
mod report;
mod routing;
mod selection;

pub(super) use report::{attach, builtin, builtin_snapshot};
pub(super) use routing::apply;
pub(super) use selection::change;

use super::rustup::Component;
use super::{clean, discovery, recipe, store, Change, Context as ToolContext, Recipe, Store, Tool};
use crate::{
    config::{Config, LanguageFormatterConfig},
    lsp::{config::LanguageServerConfig, manager::workspace_key},
    plugin::package::ActivePackage,
    utils,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use store::Installation;

const RUST: &str = include_str!("rust.toml");
const BUILTIN: &str = "builtin-rust";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    primary: String,
    #[serde(default)]
    companions: Vec<String>,
    formatter: Option<String>,
}

#[derive(Deserialize)]
struct Definition {
    default_profile: String,
    profiles: BTreeMap<String, Spec>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
struct Launch {
    command: String,
    args: Vec<String>,
    requires: Vec<String>,
    optional: Vec<String>,
    component: Option<String>,
}

struct Catalog {
    definition: Definition,
    launches: BTreeMap<String, Launch>,
    recipes: BTreeMap<String, Recipe>,
}

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

impl Catalog {
    fn load(
        meta: &toml::Value,
        id: &str,
        default: Option<&crate::config::LanguageLspConfig>,
    ) -> Result<Self> {
        let spec = meta
            .get("languages")
            .and_then(|m| m.get(id))
            .context("Missing language")?;
        let definition: Definition = spec.clone().try_into()?;
        ensure!(
            definition
                .profiles
                .contains_key(&definition.default_profile)
                && definition.profiles.len() <= 32,
            "Invalid default profile"
        );
        ensure!(
            !definition.profiles.contains_key("off"),
            "Reserved profile name off"
        );
        let tools = meta
            .get("tools")
            .and_then(toml::Value::as_table)
            .context("Missing tools")?;
        ensure!(tools.len() <= 128, "Too many profile tools");
        let mut launches = BTreeMap::new();
        let mut recipes = BTreeMap::new();
        for (name, value) in tools {
            ensure!(identifier(name), "Invalid tool ID");
            let launch: Launch = value.clone().try_into()?;
            let mut table = value.as_table().context("Invalid tool")?.clone();
            for field in [
                "command",
                "args",
                "requires",
                "optional",
                "component",
                "scope",
            ] {
                table.remove(field);
            }
            if table.get("method").and_then(toml::Value::as_str) == Some("rustup-component") {
                let valid_component = match launch.component.as_deref() {
                    Some("rust-src") => launch.command.is_empty() && launch.args.is_empty(),
                    Some("rust-analyzer") => {
                        launch.command == "rust-analyzer"
                            && (launch.args.is_empty() || launch.args == ["-v"])
                    }
                    _ => false,
                };
                ensure!(
                    valid_component
                        && value.get("scope").and_then(toml::Value::as_str)
                            == Some("project-toolchain"),
                    "Invalid rustup component"
                );
            } else {
                ensure!(
                    launch.component.is_none() && !launch.command.is_empty(),
                    "Missing command or unexpected component"
                );
                table.entry("method").or_insert_with(|| "manual".into());
                recipes.insert(
                    name.clone(),
                    Recipe::from_value(&toml::Value::Table(table))?,
                );
            }
            launches.insert(name.clone(), launch);
        }
        let mut catalog = Self {
            definition,
            launches,
            recipes,
        };
        for (name, spec) in &catalog.definition.profiles {
            ensure!(
                identifier(name) && !spec.primary.is_empty(),
                "Invalid profile"
            );
            let ids = catalog.resolve(spec, None)?;
            let mut roles = BTreeSet::new();
            for id in std::iter::once(&spec.primary)
                .chain(spec.formatter.iter())
                .chain(&spec.companions)
            {
                ensure!(roles.insert(id), "Duplicate role for {id}");
                ensure!(
                    spec.formatter.as_ref() != Some(id) || catalog.launches[id].component.is_none(),
                    "Rustup components are not formatters"
                );
                ensure!(
                    !catalog.launches[id].command.is_empty(),
                    "Missing launch command for {id}"
                );
            }
            ensure!(ids.len() <= 64, "Too many dependencies");
        }
        let primary = &catalog.definition.profiles[&catalog.definition.default_profile].primary;
        let expected = &catalog.launches[primary];
        if let Some(default) = default {
            ensure!(
                default.command.as_ref() == Some(&expected.command)
                    && default.args == expected.args,
                "Default profile does not match red-plugin.toml"
            );
        }
        catalog
            .definition
            .profiles
            .insert("off".into(), Spec::default());
        Ok(catalog)
    }

    // None visits every optional edge for validation. A concrete selection
    // visits only requested extras and their mandatory dependencies.
    fn resolve(&self, spec: &Spec, extras: Option<&[String]>) -> Result<Vec<String>> {
        let mut done = Vec::new();
        let mut visiting = BTreeSet::new();
        let enabled = |name: &String| extras.is_none_or(|e| e.contains(name));
        if !spec.primary.is_empty() {
            for name in std::iter::once(&spec.primary)
                .chain(spec.formatter.iter())
                .chain(spec.companions.iter().filter(|s| enabled(s)))
            {
                self.visit(name, extras, &mut visiting, &mut done)?;
            }
        }
        Ok(done)
    }

    fn visit(
        &self,
        id: &str,
        extras: Option<&[String]>,
        visiting: &mut BTreeSet<String>,
        done: &mut Vec<String>,
    ) -> Result<()> {
        if done.iter().any(|d| d == id) {
            return Ok(());
        }
        ensure!(visiting.insert(id.to_owned()), "Dependency cycle at {id}");
        let tool = self
            .launches
            .get(id)
            .with_context(|| format!("Unknown tool {id}"))?;
        for dep in tool.requires.iter().chain(
            tool.optional
                .iter()
                .filter(|s| extras.is_none_or(|e| e.contains(s))),
        ) {
            self.visit(dep, extras, visiting, done)?;
        }
        visiting.remove(id);
        done.push(id.to_owned());
        Ok(())
    }

    fn binding(&self, spec: &Spec) -> String {
        // Version-only updates must preserve the selected launch and receipts.
        let names = self.resolve(spec, None).expect("validated graph");
        let commands: Vec<_> = names.iter().map(|n| (n, &self.launches[n])).collect();
        store::hash(&json!([spec, commands]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Saved {
    active: Group,
    previous: Option<Group>,
    #[serde(default)]
    pub(super) notices: Vec<String>,
}

impl Saved {
    pub(super) fn installations(&self) -> impl Iterator<Item = &Installation> {
        std::iter::once(&self.active)
            .chain(self.previous.iter())
            .flat_map(|g| g.files.values())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Group {
    name: String,
    binding: String,
    optional: Vec<String>,
    files: BTreeMap<String, Installation>,
    latest: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Profile {
    pub name: String,
    pub primary: String,
    pub optional: Vec<String>,
    pub enabled: Vec<String>,
    pub selectable: bool,
    pub requirements: Vec<Requirement>,
    #[serde(skip)]
    binding: String,
    #[serde(skip)]
    spec: Spec,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Requirement {
    pub id: String,
    pub status: String,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub recommended: Option<String>,
    pub role: String,
    pub required: bool,
    pub toolchain: Option<String>,
    #[serde(skip)]
    launch: Launch,
    #[serde(skip)]
    component: Option<Component>,
    #[serde(skip)]
    recipe: Option<Recipe>,
    #[serde(skip)]
    selected: Option<Installation>,
}

impl Profile {
    pub fn summary(&self) -> String {
        if self.primary.is_empty() {
            return "Language server disabled".into();
        }
        clean(
            &self
                .requirements
                .iter()
                .filter(|d| d.required || self.enabled.contains(&d.id))
                .map(|d| {
                    format!(
                        "{} · {} {}",
                        d.id,
                        d.status.replace('_', " "),
                        d.version.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join(", "),
        )
    }

    fn selected(&self, extra: &[String]) -> Result<Vec<&Requirement>> {
        ensure!(
            self.selectable,
            "Explicit user configuration takes precedence or LSP is disabled"
        );
        ensure!(
            extra.iter().all(|id| self.optional.contains(id)),
            "Unknown optional tool"
        );
        let mut needed = BTreeSet::new();
        let mut commands = BTreeMap::new();
        let mut selected = vec![];
        // Requirements have already been sorted with dependencies first.
        for item in self.requirements.iter().rev() {
            if !(item.required || extra.contains(&item.id) || needed.contains(&item.id)) {
                continue;
            }
            ensure!(
                item.launch.command.is_empty()
                    || commands
                        .insert(&item.launch.command, &item.recipe)
                        .is_none_or(|old| old == &item.recipe),
                "Conflicting tools for {}",
                item.launch.command
            );
            needed.extend(item.launch.requires.iter().cloned());
            selected.push(item);
        }
        selected.reverse();
        Ok(selected)
    }
}
