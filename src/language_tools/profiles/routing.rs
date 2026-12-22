//! Apply validated profile choices to named server and formatter routes.
use super::*;

fn launch_command(
    config: &mut LanguageServerConfig,
    item: &Launch,
    file: Option<&Installation>,
    deps: &[PathBuf],
) {
    if config.command != item.command || config.args != item.args {
        // Options for the default server (e.g. rust-analyzer) are not portable.
        config.initialization_options = None;
        config.settings = None;
    }
    config.command = item.command.clone();
    config.args = item.args.clone();
    if let Some(file) = file {
        config.command = file.path.to_string_lossy().into_owned();
        if let Some(home) = &file.k1_home {
            config
                .env
                .insert("K1_HOME".into(), home.to_string_lossy().into_owned());
        }
    }
    if !deps.is_empty() {
        let path = config
            .env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        if let Ok(combined) =
            std::env::join_paths(deps.iter().cloned().chain(std::env::split_paths(&path)))
        {
            config
                .env
                .insert("PATH".into(), combined.to_string_lossy().into_owned());
        }
    }
}

fn route(config: &mut Config, id: &str, name: &str, base: &str, catalog: &Catalog, store: &Store) {
    if config.package_tools.explicit.contains(name) {
        return;
    }
    let Some(template) = config.lsp.servers.get(name).cloned() else {
        return;
    };
    for (key, saved) in store
        .groups
        .range(base.to_owned()..)
        .take_while(|(key, _)| key.starts_with(base))
    {
        let scope = key.split_once(':').map(|(_, root)| Path::new(root));
        let route = scope.map_or_else(|| name.into(), |p| workspace_key(name, p));
        let group = &saved.active;
        let Some(profile) = catalog.definition.profiles.get(&group.name) else {
            config.lsp.profile_servers.insert(route, vec![]);
            continue;
        };
        let damaged: BTreeSet<_> = group
            .files
            .iter()
            .filter(|(_, f)| !f.valid())
            .map(|(id, _)| id)
            .collect();
        if group.binding != catalog.binding(profile) || profile.primary.is_empty() {
            config.lsp.profile_servers.insert(route, vec![]);
            continue;
        }
        let mut servers = vec![];
        let selected = std::iter::once(&profile.primary).chain(
            profile
                .companions
                .iter()
                .filter(|id| group.optional.contains(id)),
        );
        for server in selected {
            let launch = &catalog.launches[server];
            let mut definition = template.clone();
            let mut deps = Vec::new();
            if catalog
                .visit(
                    server,
                    Some(&group.optional),
                    &mut BTreeSet::new(),
                    &mut deps,
                )
                .is_err()
            {
                continue;
            }
            if deps.iter().any(|dep| damaged.contains(dep)) {
                if server == &profile.primary {
                    break;
                }
                continue;
            }
            let paths = deps
                .iter()
                .filter(|s| *s != server)
                .filter_map(|id| group.files.get(id)?.path.parent().map(Path::to_owned))
                .collect::<Vec<_>>();
            launch_command(&mut definition, launch, group.files.get(server), &paths);
            let server_name = if *server == profile.primary {
                name.to_string()
            } else {
                definition.file_extensions.clear();
                definition.filenames.clear();
                definition.documents.clear();
                format!("profile/{id}/{server}")
            };
            if let Some(root) = scope {
                config
                    .lsp
                    .project_servers
                    .insert(workspace_key(&server_name, root), definition);
            } else {
                config.lsp.servers.insert(server_name.clone(), definition);
            }
            servers.push(server_name);
        }
        config.lsp.profile_servers.insert(route, servers);
        if let Some(fmt) = profile
            .formatter
            .as_ref()
            .filter(|id| !damaged.contains(id))
        {
            if let Some(lang) = config.languages.get_mut(id) {
                let launch = &catalog.launches[fmt];
                let mut format =
                    lang.formatter
                        .clone()
                        .unwrap_or_else(|| LanguageFormatterConfig {
                            root_markers: template.root_markers.clone(),
                            ..Default::default()
                        });
                format.command = launch.command.clone();
                format.args = launch.args.clone();
                format.name = fmt.clone();
                if let Some(selected) = group.files.get(fmt) {
                    format = selected.format(&format);
                }
                config
                    .package_tools
                    .formatters
                    .entry(id.into())
                    .or_default()
                    .entry(scope.unwrap_or_else(|| Path::new("")).to_owned())
                    .or_insert(format);
            }
        }
    }
}

pub(in crate::language_tools) fn apply(
    config: &mut Config,
    packages: &[ActivePackage],
    store: &Store,
) {
    if store.groups.is_empty() {
        return;
    }
    let mut seen = BTreeSet::new();
    for pkg in packages {
        let Ok(Some(meta)) = recipe::metadata(&pkg.root) else {
            continue;
        };
        if meta.get("schema_version").and_then(toml::Value::as_integer) != Some(2) {
            continue;
        }
        for (id, lang) in &pkg.manifest.languages {
            if !config.package_language_ids.contains(id)
                || !config.languages.contains_key(id)
                || !seen.insert(id)
            {
                continue;
            }
            if let (Some(lsp), Ok(catalog)) =
                (&lang.lsp, Catalog::load(&meta, id, lang.lsp.as_ref()))
            {
                route(
                    config,
                    id,
                    lsp.server.as_deref().unwrap_or(id),
                    &store::key(pkg, id, "lsp"),
                    &catalog,
                    store,
                );
            }
        }
    }
    if !config
        .languages
        .get("rust")
        .is_some_and(|l| l.lsp.is_some())
    {
        let catalog = Catalog::load(&toml::from_str(RUST).expect("Rust metadata"), "rust", None)
            .expect("Rust profiles");
        route(config, "rust", "rust", BUILTIN, &catalog, store);
    }
}
