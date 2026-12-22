use super::*;
use crate::language::finalize_language_configuration;
use std::fs;

#[test]
fn version_order_matches_editor_fixtures() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../tests/fixtures/language_tools/versions.json"
    ))
    .unwrap();
    for case in cases {
        let recipe = Recipe {
            version_scheme: case["scheme"].as_str().unwrap().into(),
            ..Default::default()
        };
        assert_eq!(
            version_status(
                &recipe,
                case["installed"].as_str().unwrap(),
                case["wanted"].as_str().unwrap()
            ),
            case["status"].as_str().unwrap()
        );
    }
}

#[test]
fn latest_compatible_requires_a_stable_artifact_for_this_host() {
    let mut recipe = Recipe {
        method: "archive".into(),
        version_scheme: "semver".into(),
        ..Default::default()
    };
    let target = recipe::Target {
        url: "https://github.com/example/demo/releases/download/v1/server.tar.gz".into(),
        sha256: "0".repeat(64),
        executable: "server".into(),
        executable_sha256: None,
        k1_home: None,
        required_paths: vec![],
    };
    recipe.recommended.version = "1.0.0".into();
    recipe
        .recommended
        .targets
        .insert(crate::grammar::host_target().into(), target);
    for v in ["1.10.0", "2.0.0-beta", "1.5.0"] {
        recipe.releases.push(recipe::Release {
            version: v.into(),
            ..recipe.recommended.clone()
        });
    }
    recipe.releases.push(recipe::Release {
        version: "3.0.0".into(),
        ..Default::default()
    });
    assert_eq!(recipe.select(true).unwrap().version, "1.10.0");
    assert_eq!(recipe.select(false).unwrap().version, "1.0.0");
}

fn configuration(dir: &Path) -> Config {
    let mut loaded = Config::load_user_file(&dir.join("config.toml"), &[]).unwrap();
    finalize_language_configuration(&mut loaded, dir).unwrap();
    loaded.config
}

async fn install(root: &Path) -> (PathBuf, PathBuf) {
    let pkg = root.join("package");
    let profile = root.join("config");
    fs::create_dir(&pkg).unwrap();
    fs::create_dir(&profile).unwrap();
    fs::write(
        pkg.join("red-plugin.toml"),
        r#"
schema_version=1
[plugin]
id="sample"
name="Sample"
version="0.1.0"
red_api="^0.12.0"
[languages.sample]
extensions=["sample"]
[languages.sample.lsp]
command="sample-missing-server"
root_markers=["project"]
[languages.sample.formatter]
name="Sample"
command="sample-fmt"
root_markers=["project"]
"#,
    )
    .unwrap();
    PluginPackageManager::new(&profile)
        .install_path(&pkg)
        .await
        .unwrap();
    (pkg, profile)
}

fn report(dir: &Path, file: Option<&Path>, role: &str) -> Tool {
    inspect_scoped(dir, &configuration(dir), file)
        .unwrap()
        .into_iter()
        .find(|t| t.language == "sample" && t.role == role)
        .unwrap()
}

fn executable(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"Never executed during discovery").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

#[tokio::test]
async fn stale_offers_and_invalid_metadata_preserve_the_current_selection() {
    let temp = tempfile::tempdir().unwrap();
    let (pkg, dir) = install(temp.path()).await;
    let file = executable(&dir, "first");
    let tool = report(&dir, None, "lsp");
    assert_eq!(tool.status, "missing");
    change(&tool, Change::Locate(file.clone())).await.unwrap();
    assert!(change(&tool, Change::Locate(file.clone())).await.is_err());
    let previous = report(&dir, None, "lsp");
    fs::write(
        pkg.join("red-tools.toml"),
        "schema_version=1\n[languages.sample.lsp]\nmethod='unsupported'",
    )
    .unwrap();
    assert!(change(&previous, Change::Forget).await.is_err());
    let active = report(&dir, None, "lsp");
    assert_eq!(active.path.as_ref(), Some(&file));
    assert!(active
        .instructions
        .as_deref()
        .unwrap()
        .contains("unsupported"));
    assert!(active.offer(false).is_none());
    fs::write(&file, b"replaced").unwrap();
    assert_eq!(report(&dir, None, "lsp").status, "altered");
    assert_ne!(
        configuration(&dir).lsp.servers["sample"].command,
        file.to_string_lossy()
    );
}

#[tokio::test]
async fn project_choice_rolls_back_and_never_replaces_user_or_other_project_routes() {
    let temp = tempfile::tempdir().unwrap();
    let (_, dir) = install(temp.path()).await;
    let a = executable(&dir, "ver1");
    let b = executable(&dir, "ver2");
    let project = dir.join("example");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("project"), "").unwrap();
    let file = project.join("demo.sample");
    for role in ["lsp", "formatter"] {
        change(&report(&dir, None, role), Change::Locate(a.clone()))
            .await
            .unwrap();
        change(&report(&dir, Some(&file), role), Change::Locate(b.clone()))
            .await
            .unwrap();
        assert_eq!(report(&dir, Some(&file), role).path.as_ref(), Some(&b));
        assert_eq!(report(&dir, None, role).path.as_ref(), Some(&a));
        change(&report(&dir, Some(&file), role), Change::Locate(a.clone()))
            .await
            .unwrap();
        change(&report(&dir, Some(&file), role), Change::Rollback)
            .await
            .unwrap();
        assert_eq!(report(&dir, Some(&file), role).path.as_ref(), Some(&b));
    }
    let config = configuration(&dir);
    let doc = crate::lsp::LspManager::new(config.lsp.clone())
        .resolve_document(file.to_str().unwrap())
        .unwrap();
    let server =
        crate::lsp::manager::launch_config(&config.lsp, &crate::lsp::manager::client_key(&doc))
            .unwrap();
    assert_eq!(server.command, b.to_string_lossy());
    let local = project.join("node_modules/.bin");
    fs::create_dir_all(&local).unwrap();
    let formatter = executable(&local, "sample-fmt");
    assert_eq!(report(&dir, Some(&file), "formatter").path, Some(formatter));
    fs::write(
        dir.join("config.toml"),
        "[lsp.servers.sample]\ncommand='custom-server'",
    )
    .unwrap();
    let tool = report(&dir, Some(&file), "lsp");
    assert_eq!(tool.status, "overridden");
    assert!(!tool.can_locate);
    assert_eq!(tool.command, "custom-server");
}

fn select(name: &str, optional: &[&str]) -> Change {
    Change::Profile {
        name: name.into(),
        optional: optional.iter().map(|s| s.to_string()).collect(),
        update: false,
        latest: false,
    }
}

#[test]
fn rust_default_and_explicit_glancer_have_different_requirements() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let rust = |cfg: &Config| inspect(dir, cfg, None).unwrap().remove(0);
    let tool = rust(&configuration(dir));
    assert_eq!(tool.active_profile.as_deref(), Some("analyzer"));
    assert_eq!(tool.command, "rust-analyzer");
    fs::write(
        dir.join("config.toml"),
        r#"
[lsp.servers.rust]
command = "rust-glancer"
args = ["lsp"]
language_id = "rust"
file_extensions = ["rs"]
root_markers = ["Cargo.toml", ".git"]
[lsp.servers.rust.initialization_options.diagnostics]
onStartup = false
onSave = true
command = "check"
"#,
    )
    .unwrap();
    let cfg = configuration(dir);
    let tool = rust(&cfg);
    assert_eq!(tool.active_profile.as_deref(), Some("glancer"));
    assert_eq!(tool.source, "user");
    assert!(tool.profile_review(&select("analyzer", &[])).is_err());
    let profile = tool.profiles.iter().find(|p| p.name == "glancer").unwrap();
    assert!(profile.selectable);
    assert_eq!(
        profile
            .requirements
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["rust-src", "rust-glancer"]
    );
    assert_eq!(
        cfg.lsp.servers["rust"]
            .initialization_options
            .as_ref()
            .unwrap()["diagnostics"]["onSave"],
        true
    );
}

#[tokio::test]
async fn alternative_and_companion_apply_only_to_selected_project_and_can_be_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let (pkg, dir) = install(tmp.path()).await;
    let bin = executable(&dir, "primary");
    let lint = executable(&dir, "linter");
    let m = format!(
        r#"
schema_version=2
[languages.sample]
default_profile="ordinary"
[languages.sample.profiles.ordinary]
primary="default"
[languages.sample.profiles.alt]
primary="other"
companions=["lint"]
[tools.default]
command="sample-missing-server"
[tools.other]
command={bin:?}
requires=["dep"]
[tools.lint]
command={lint:?}
requires=["dep"]
[tools.dep]
command="git"
"#
    );
    fs::write(pkg.join("red-tools.toml"), &m).unwrap();
    fs::write(dir.join("project"), "").unwrap();
    let file = dir.join("doc.sample");
    let tool = report(&dir, Some(&file), "lsp");
    let action = select("alt", &["lint"]);
    assert_eq!(
        tool.profile_review(&action)
            .unwrap()
            .matches("dep ·")
            .count(),
        1
    );
    change(&tool, action).await.unwrap();
    let servers = |file: &Path| {
        let config = configuration(&dir);
        let mgr = crate::lsp::LspManager::new(config.lsp.clone());
        mgr.resolve_documents(file.to_str().unwrap())
            .iter()
            .map(|doc| {
                crate::lsp::manager::launch_config(
                    &config.lsp,
                    &crate::lsp::manager::client_key(doc),
                )
                .unwrap()
                .command
                .clone()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        servers(&file),
        vec![bin.to_string_lossy(), lint.to_string_lossy()]
    );
    assert_eq!(
        servers(&pkg.join("other.sample")),
        ["sample-missing-server"]
    );
    change(&report(&dir, Some(&file), "lsp"), select("off", &[]))
        .await
        .unwrap();
    assert!(servers(&file).is_empty());
    assert!(configuration(&dir).languages["sample"].formatter.is_some());
    change(&report(&dir, Some(&file), "lsp"), Change::Rollback)
        .await
        .unwrap();
    assert_eq!(servers(&file).len(), 2);
    let invalid = m.replace("command=\"git\"", "command=\"git\"\nrequires=[\"other\"]");
    fs::write(pkg.join("red-tools.toml"), invalid).unwrap();
    let tool = report(&dir, Some(&file), "lsp");
    assert!(tool.profiles.is_empty());
    assert!(tool.instructions.unwrap().contains("cycle"));
    assert_eq!(servers(&file), ["sample-missing-server"]);
}

#[tokio::test]
async fn a_sidecar_cannot_misrepresent_the_default_or_a_rustup_command() {
    let tmp = tempfile::tempdir().unwrap();
    let (pack, dir) = install(tmp.path()).await;
    let metadata = pack.join("red-tools.toml");
    let spec = r#"
schema_version = 2
[languages.sample]
default_profile = "main"
[languages.sample.profiles.main]
primary = "server"
[tools.server]
command = "different"
"#;
    fs::write(&metadata, spec).unwrap();
    let tool = report(&dir, None, "lsp");
    assert_eq!(tool.command, "sample-missing-server");
    assert!(tool.profiles.is_empty());
    assert!(tool.instructions.unwrap().contains("Default profile"));
    fs::write(&metadata,format!("{spec}\nmethod = 'rustup-component'\ncomponent = 'rust-analyzer'\nscope = 'project-toolchain'")).unwrap();
    assert!(report(&dir, None, "lsp")
        .instructions
        .unwrap()
        .contains("Invalid rustup component"));
}

#[tokio::test]
async fn a_rust_member_uses_the_profile_selected_for_its_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let sub = root.join("member");
    fs::create_dir_all(sub.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=['member']\n").unwrap();
    fs::write(
        sub.join("Cargo.toml"),
        "[package]\nname='a'\nversion='0.1.0'\n",
    )
    .unwrap();
    let file = sub.join("src/lib.rs");
    fs::write(&file, "").unwrap();
    let tool = inspect_scoped(&root, &configuration(&root), Some(&file))
        .unwrap()
        .remove(0);
    assert_eq!(tool.project.as_ref(), Some(&root));
    change(&tool, select("off", &[])).await.unwrap();
    let manager = crate::lsp::LspManager::new(configuration(&root).lsp);
    assert!(manager.resolve_documents(file.to_str().unwrap()).is_empty());
}

#[tokio::test]
async fn quick_enable_rejects_replaced_bytes_and_publishes_only_the_reviewed_candidate() {
    let temp = tempfile::tempdir().unwrap();
    let (_, dir) = install(temp.path()).await;
    let path = executable(&dir, "outside");
    let mut tool = report(&dir, None, "lsp");
    tool.candidates = vec![path.clone()];
    let previous = tool.setup_candidates().remove(0);
    assert_eq!(previous.version, None);
    fs::write(&path, "different server").unwrap();
    assert!(tool.use_candidate(&previous).await.is_err());
    assert!(report(&dir, None, "lsp").path.is_none());
    let current = tool.setup_candidates().remove(0);
    tool.use_candidate(&current).await.unwrap();
    assert_eq!(report(&dir, None, "lsp").path.as_ref(), Some(&path));
}
