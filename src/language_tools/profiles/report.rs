//! Offline inspection of built-in and packaged profiles.
use super::*;

pub(in crate::language_tools) fn builtin_snapshot(dir: &Path) -> String {
    store::hash(&json!([RUST, store::digest(&dir.join("config.toml")).ok()]))
}

pub(in crate::language_tools) fn builtin(
    dir: &Path,
    config: &Config,
    store: &Store,
    file: Option<&Path>,
    scoped: bool,
) -> Option<Tool> {
    let server = config.lsp.servers.get("rust")?;
    let project = file
        .map(|f| crate::lsp::manager::rust_tool_project(f, server))
        .filter(|d| scoped || store.groups.contains_key(&store::scoped(BUILTIN, Some(d))));
    let key = store::scoped(BUILTIN, project.as_deref());
    let explicit = config.package_tools.explicit.contains("rust")
        || config
            .languages
            .get("rust")
            .is_some_and(|l| l.lsp.is_some());
    let mut tool = Tool {
        package: BUILTIN.into(),
        language: "rust".into(),
        role: "lsp".into(),
        origin: "built-in".into(),
        command: server.command.clone(),
        project,
        source: if explicit { "user" } else { "package" }.into(),
        status: if !config.lsp.enabled {
            "disabled"
        } else if explicit {
            "overridden"
        } else {
            "found"
        }
        .into(),
        path: utils::find_executable_with_path(
            &server.command,
            server.env.get("PATH").map(String::as_str),
        ),
        context: Box::new(ToolContext {
            dir: dir.to_owned(),
            key,
            snapshot: builtin_snapshot(dir),
            builtin: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    attach(
        &mut tool,
        &toml::from_str(RUST).expect("bundled Rust profiles"),
        config,
        store,
        BUILTIN,
        file,
        None,
    );
    Some(tool)
}

pub(in crate::language_tools) fn attach(
    tool: &mut Tool,
    meta: &toml::Value,
    config: &Config,
    store: &Store,
    base: &str,
    file: Option<&Path>,
    default: Option<&crate::config::LanguageLspConfig>,
) {
    if meta.get("schema_version").and_then(toml::Value::as_integer) != Some(2) {
        return;
    }
    let catalog = match Catalog::load(meta, &tool.language, default) {
        Ok(c) => c,
        Err(e) => {
            tool.instructions = Some(clean(&format!("Ignoring invalid profiles: {e}")));
            return;
        }
    };
    let saved = store.groups.get(&tool.context.key);
    let group = saved.or_else(|| store.groups.get(base)).map(|g| &g.active);
    tool.context.group = saved.cloned();
    let disabled = tool.status == "disabled";
    let explicit = tool.source == "user";
    let name = default
        .and_then(|l| l.server.as_deref())
        .unwrap_or(&tool.language);
    let server = config.lsp.servers.get(name);
    let mut active = group
        .map(|g| g.name.clone())
        .unwrap_or_else(|| catalog.definition.default_profile.clone());
    if explicit {
        let mut matches = catalog.definition.profiles.iter().filter(|(_, spec)| {
            let Some(launch) = catalog.launches.get(&spec.primary) else {
                return false;
            };
            server.is_some_and(|s| {
                Path::new(&s.command)
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().trim_end_matches(".exe") == launch.command)
                    && s.args == launch.args
            })
        });
        let first = matches.next();
        active = first
            .filter(|_| matches.next().is_none())
            .map_or_else(|| "custom".into(), |(name, _)| name.clone());
    }
    let directory = file
        .and_then(Path::parent)
        .map(Path::to_owned)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let env = server.map(|s| s.env.clone()).unwrap_or_default();
    for (name, spec) in &catalog.definition.profiles {
        let current = group.filter(|g| g.name == *name && (!explicit || *name == active));
        let binding = catalog.binding(spec);
        let current = current.filter(|g| g.binding == binding);
        let enabled = current.map(|g| g.optional.clone()).unwrap_or_default();
        let required = catalog.resolve(spec, Some(&[])).unwrap();
        let ids = catalog.resolve(spec, None).unwrap();
        let mut optional = spec.companions.clone();
        let mut requirements = vec![];
        for id in ids {
            let launch = &catalog.launches[&id];
            optional.extend(launch.optional.iter().cloned());
            let role = if id == spec.primary || spec.companions.contains(&id) {
                "lsp"
            } else if spec.formatter.as_ref() == Some(&id) {
                "formatter"
            } else {
                "dependency"
            };
            let recipe = catalog.recipes.get(&id);
            let component = launch
                .component
                .as_deref()
                .and_then(|n| Component::resolve(n, &directory, &env));
            let protected = explicit && active == *name && id == spec.primary;
            let selected = current
                .and_then(|g| g.files.get(&id))
                .filter(|_| !protected);
            let valid = selected.filter(|s| s.valid());
            let command = if protected {
                &tool.command
            } else {
                &launch.command
            };
            let mut path = valid.map(|s| s.path.clone()).or_else(|| {
                utils::find_executable_with_path(command, env.get("PATH").map(String::as_str))
            });
            if let Some(c) = &component {
                // An installed rustup proxy alone does not provide the component.
                if c.name == "rust-src" || (!protected && selected.is_none()) {
                    path = c.present().then(|| c.path.clone());
                }
            }
            let version = valid
                .and_then(|v| v.version.clone())
                .or_else(|| discovery::version(path.as_ref()?, recipe?))
                .or_else(|| {
                    component
                        .as_ref()
                        .filter(|c| c.present())
                        .map(|c| c.toolchain.clone())
                });
            let recommended = recipe
                .map(|r| r.recommended.version.clone())
                .filter(|v| !v.is_empty());
            let expected = if current.is_some_and(|c| c.latest) {
                recipe
                    .and_then(|r| r.select(true))
                    .map(|r| &r.version)
                    .or(recommended.as_ref())
            } else {
                recommended.as_ref()
            };
            let status = if selected.is_some() && valid.is_none() {
                "altered"
            } else if path.is_none() && launch.component.is_some() && component.is_none() {
                "toolchain_missing"
            } else if path.is_none() {
                "missing"
            } else if let (Some(r), Some(v), Some(goal)) = (recipe, &version, expected) {
                crate::language_tools::version_status(r, v, goal)
            } else if version.is_none() && recommended.is_some() {
                "unverified"
            } else {
                "found"
            };
            requirements.push(Requirement {
                id: id.clone(),
                required: required.contains(&id),
                toolchain: component.as_ref().map(|c| c.toolchain.clone()),
                role: role.into(),
                path,
                version,
                status: status.into(),
                recommended,
                launch: launch.clone(),
                component,
                recipe: recipe.cloned(),
                selected: valid.cloned(),
            });
        }
        optional.sort();
        optional.dedup();
        optional.retain(|s| !required.contains(s));
        let profile = Profile {
            name: name.clone(),
            primary: spec.primary.clone(),
            optional,
            enabled,
            requirements,
            binding,
            spec: spec.clone(),
            selectable: !disabled && (!explicit || active == *name),
        };
        if *name == active {
            if let Some(primary) = profile
                .requirements
                .iter()
                .find(|r| r.id == profile.primary)
            {
                if !explicit {
                    tool.command = primary.launch.command.clone();
                }
                tool.path = primary.path.clone();
                tool.installed = primary.version.clone();
                tool.recommended = primary.recommended.clone();
                tool.compatible = primary
                    .recipe
                    .as_ref()
                    .and_then(|r| r.select(true))
                    .map(|r| r.version.clone());
                tool.context.recipe = primary.recipe.clone();
                tool.context.args = primary.launch.args.clone();
                if !disabled {
                    tool.status = if profile
                        .requirements
                        .iter()
                        .any(|r| r.required && r.id != profile.primary && r.path.is_none())
                    {
                        "component_missing".into()
                    } else {
                        primary.status.clone()
                    };
                }
                if let Some(selected) = primary.selected.as_ref().filter(|_| !explicit) {
                    tool.source = if selected.artifact.is_some() {
                        "managed"
                    } else {
                        "selected"
                    }
                    .into();
                }
            } else {
                tool.status = "disabled".into();
                tool.path = None;
                tool.command = "off".into();
            }
        }
        tool.profiles.push(profile);
    }
    let invalid = group.is_some_and(|g| {
        !catalog
            .definition
            .profiles
            .get(&g.name)
            .is_some_and(|p| catalog.binding(p) == g.binding)
    });
    if !explicit && invalid {
        active = "off".into();
        tool.status = "altered".into();
        tool.path = None;
        tool.command = "off".into();
        tool.instructions = Some("Saved profile changed. Review and select it again.".into());
    }
    if let Some(group) = saved.or_else(|| store.groups.get(base)) {
        for warning in &group.notices {
            if warning.starts_with("Skipped") || warning.starts_with("Kept optional") {
                tool.warnings = true;
            }
            let notes = tool.instructions.get_or_insert_default();
            if !notes.is_empty() {
                notes.push(' ');
            }
            notes.push_str(&clean(warning));
        }
    }
    tool.can_locate = !explicit && !disabled && active != "off";
    tool.candidates = if tool.can_locate && tool.path.is_none() {
        discovery::candidates(&tool.command)
    } else {
        vec![]
    };
    tool.can_forget = saved.is_some();
    tool.can_rollback = !explicit && saved.is_some_and(|g| g.previous.is_some());
    tool.active_profile = Some(active);
}
