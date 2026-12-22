//! Exercise the real CLI with an isolated rustup home and no external tools.
#![cfg(unix)]

use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::Path,
    process::{Command, Output},
};

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn red(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_red"));
    command
        .env_clear()
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .env("RUSTUP_HOME", home.join(".rustup"));
    for key in ["CONFIG", "CACHE", "DATA", "STATE"] {
        command.env(format!("XDG_{key}_HOME"), home.join(key.to_lowercase()));
    }
    command
}

fn report(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reports: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reports.len(), 1);
    reports.into_iter().next().unwrap()
}

#[test]
fn configured_glancer_only_installs_rust_src_for_the_selected_toolchain_after_consent() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let host = red::language::host_target();
    let stable = format!("stable-{host}");
    let preview = format!("beta-{host}");
    for channel in [&stable, &preview] {
        let dir = home.join(".rustup/toolchains").join(channel);
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/rustc"), "").unwrap();
        let src = dir.join("lib/rustlib/src/rust/library/core/src");
        fs::create_dir_all(&src).unwrap();
        if channel == &stable {
            fs::write(src.join("lib.rs"), "").unwrap();
        }
    }
    fs::write(
        home.join(".rustup/settings.toml"),
        format!("default_toolchain = '{stable}'\n"),
    )
    .unwrap();
    fs::create_dir(home.join("project")).unwrap();
    fs::write(
        home.join("project/rust-toolchain.toml"),
        "[toolchain]\nchannel = 'beta'\n",
    )
    .unwrap();
    fs::write(home.join("project/Cargo.toml"), "").unwrap();
    fs::write(home.join("project/main.rs"), "fn main() {}\n").unwrap();
    fs::create_dir(home.join("bin")).unwrap();
    script(&home.join("bin/rust-glancer"), "exit 42");
    script(
        &home.join("bin/rustup"),
        r#"
echo "$*" >> "$HOME/calls"
test "$1 $2 $3 $4" = 'component add rust-src --toolchain'
test "$#" = 5
: > "$RUSTUP_HOME/toolchains/$5/lib/rustlib/src/rust/library/core/src/lib.rs"
"#,
    );
    fs::create_dir_all(home.join("config/red")).unwrap();
    let config = home.join("config/red/config.toml");
    let original = r#"[lsp.servers.rust]
command = "rust-glancer"
args = ["lsp"]
language_id = "rust"
file_extensions = ["rs"]
root_markers = ["Cargo.toml"]
[lsp.servers.rust.initialization_options.diagnostics]
onStartup = false
onSave = true
command = "check"
"#;
    fs::write(&config, original).unwrap();
    let tools = |args: &[&str]| {
        red(home)
            .args([
                "language",
                "tools",
                "rust",
                "--file",
                "project/main.rs",
                "--json",
            ])
            .args(args)
            .output()
            .unwrap()
    };
    let current = report(tools(&[]));
    assert_eq!(current["active_profile"], "glancer");
    assert_eq!(current["status"], "component_missing");
    assert!(!tools(&["--profile", "analyzer", "--yes"]).status.success());
    let review = tools(&["--profile", "glancer"]);
    assert!(!review.status.success());
    assert!(String::from_utf8_lossy(&review.stderr).contains(&format!(
        "rustup component add rust-src --toolchain {preview}"
    )));
    assert!(!home.join("calls").exists());

    let result = report(tools(&["--profile", "glancer", "--yes"]));
    assert_eq!(result["active_profile"], "glancer");
    assert_ne!(result["status"], "component_missing");
    assert_eq!(
        fs::read_to_string(home.join("calls")).unwrap(),
        format!("component add rust-src --toolchain {preview}\n")
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), original);

    fs::write(&config, format!("[lsp]\nenabled = false\n{original}")).unwrap();
    let disabled = report(tools(&[]));
    assert_eq!(disabled["status"], "disabled");
    assert!(!tools(&["--profile", "glancer", "--yes"]).status.success());
}

#[test]
fn project_profiles_review_shared_prerequisites_and_preserve_extras_on_update() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    for path in ["bin", "pack", "one", "two"] {
        fs::create_dir(home.join(path)).unwrap();
    }
    for file in [
        "one/demo.toml",
        "two/demo.toml",
        "one/file.demo",
        "two/file.demo",
    ] {
        fs::write(home.join(file), "").unwrap();
    }
    for name in ["legacy", "main", "sdk", "lint", "extra"] {
        script(&home.join("bin").join(name), "exit 42");
    }
    let pack = home.join("pack");
    fs::write(
        pack.join("red-plugin.toml"),
        r#"
schema_version = 1
[plugin]
id = "demo-language"
name = "Demo"
version = "0.1.0"
red_api = "^0.12.0"
[languages.demo]
extensions = ["demo"]
[languages.demo.lsp]
command = "legacy"
root_markers = ["demo.toml"]
"#,
    )
    .unwrap();
    fs::write(
        pack.join("red-tools.toml"),
        r#"
schema_version = 2
[languages.demo]
default_profile = "plain"
[languages.demo.profiles.plain]
primary = "legacy"
[languages.demo.profiles.full]
primary = "main"
companions = ["lint"]
[tools.legacy]
command = "legacy"
[tools.main]
command = "main"
requires = ["sdk"]
optional = ["extra", "download", "dependent"]
[tools.sdk]
command = "sdk"
[tools.lint]
command = "lint"
requires = ["sdk"]
[tools.extra]
command = "extra"
[tools.download]
command = "sample-download"
method = "npm"
version = "1.0.0"
version_scheme = "semver"
package = "sample-download"
integrity = "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="
[tools.dependent]
command = "dependent"
requires = ["missing"]
[tools.missing]
command = "missing"
"#,
    )
    .unwrap();
    let install = red(home)
        .args(["plugin", "install", "--path"])
        .arg(&pack)
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let tools = |file: &str, args: &[&str]| {
        red(home)
            .args(["language", "tools", "demo", "--json", "--file", file])
            .args(args)
            .output()
            .unwrap()
    };
    let file = "one/file.demo";
    let select = [
        "--profile",
        "full",
        "--optional",
        "lint",
        "--optional",
        "extra",
    ];
    let review = tools(file, &select);
    assert!(!review.status.success());
    assert_eq!(
        String::from_utf8_lossy(&review.stderr)
            .matches("sdk ·")
            .count(),
        1
    );
    assert_eq!(report(tools(file, &[]))["active_profile"], "plain");
    let mut args = select.to_vec();
    args.push("--yes");
    assert_eq!(report(tools(file, &args))["active_profile"], "full");
    assert_eq!(
        report(tools("two/file.demo", &[]))["active_profile"],
        "plain"
    );
    let enabled = |report: &Value| {
        report["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "full")
            .unwrap()["enabled"]
            .as_array()
            .unwrap()
            .clone()
    };
    let updated = report(tools(file, &["--update", "--yes"]));
    let extras = enabled(&updated);
    assert!(extras.iter().any(|e| e == "lint"));
    assert!(extras.iter().any(|e| e == "extra"));
    // A missing prerequisite and a transfer failure must not disable the
    // selected primary, the working companion or their shared SDK.
    script(
        &home.join("bin/python3"),
        "/bin/cat >/dev/null\necho 'simulated transfer error' >&2\nexit 1",
    );
    args.extend(["--optional", "dependent", "--optional", "download"]);
    let partial = report(tools(file, &args));
    assert_eq!(partial["active_profile"], "full");
    assert_eq!(enabled(&partial), extras);
    let warnings = partial["instructions"].as_str().unwrap();
    assert!(
        warnings.contains("Skipped optional dependent"),
        "{warnings}"
    );
    assert!(warnings.contains("simulated transfer error"), "{warnings}");
    assert!(enabled(&report(tools(
        file,
        &["--profile", "full", "--no-optional", "--yes"]
    )))
    .is_empty());
    for (operation, name) in [
        (vec!["--profile", "off", "--yes"], "off"),
        (vec!["--rollback", "--yes"], "full"),
        (vec!["--forget", "--yes"], "plain"),
    ] {
        assert_eq!(report(tools(file, &operation))["active_profile"], name);
    }
}
