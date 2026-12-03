#![cfg(unix)]

use std::{fs, process::Command};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

#[cfg(unix)]
fn fake_codex(directory: &std::path::Path, version: &str) -> std::path::PathBuf {
    let path = directory.join("codex");
    fs::write(&path, format!("#!/bin/sh\necho 'codex-cli {version}'\n")).unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn direct_codex_check_reports_a_compatible_cli_as_ready() {
    let directory = tempfile::tempdir().unwrap();
    let codex = fake_codex(directory.path(), "0.144.5");
    let output = Command::new(env!("CARGO_BIN_EXE_red"))
        .args([
            "--agent-check",
            "--strict",
            "-c",
            &format!("agent.command={:?}", codex.display().to_string()),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("backend: Codex app-server"), "{stdout}");
    assert!(stdout.contains("agent-edit readiness: ready"), "{stdout}");
    assert!(stdout.contains("codex-cli 0.144.5"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn direct_codex_check_rejects_an_old_cli() {
    let directory = tempfile::tempdir().unwrap();
    let codex = fake_codex(directory.path(), "0.100.0");
    let output = Command::new(env!("CARGO_BIN_EXE_red"))
        .args([
            "--agent-check",
            "--strict",
            "-c",
            &format!("agent.command={:?}", codex.display().to_string()),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(
        stdout.contains("agent-edit readiness: not ready"),
        "{stdout}"
    );
    assert!(stdout.contains("0.144.1 or newer"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn agent_check_does_not_initialize_unrelated_runtime_resources() {
    let directory = tempfile::tempdir().unwrap();
    let codex = fake_codex(directory.path(), "0.144.5");
    let config = tempfile::tempdir().unwrap();
    let config_dir = config.path().join("red");
    fs::create_dir(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.toml"),
        format!(
            "log_file = {:?}\ntheme = \"missing-agent-check-theme.json\"\n",
            config.path().join("missing").join("red.log")
        ),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_red"))
        .args([
            "--agent-check",
            "--strict",
            "-c",
            &format!("agent.command={:?}", codex.display().to_string()),
        ])
        .env("XDG_CONFIG_HOME", config.path())
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "agent-check failed with {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(stdout.contains("agent-edit readiness: ready"), "{stdout}");
}

#[test]
fn claude_check_gates_only_the_selected_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let claude = tmp.path().join("claude");
    for (version, ready) in [("2.1.319", false), ("2.1.322", true)] {
        fs::write(
            &claude,
            format!(
                "#!/bin/sh\n[ \"$1\" = --version ] || exit 2\necho '{version} (Claude Code)'\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_red"))
            .args([
                "--agent-check",
                "--strict",
                "-c",
                "agent.backend=claude",
                "-c",
                "agent.command=/nonexistent/codex",
                "-c",
                &format!("agent.claude_command={:?}", claude.display().to_string()),
            ])
            .env("XDG_CONFIG_HOME", tmp.path())
            .env("HOME", tmp.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.success(), ready, "{stdout}");
        assert!(
            stdout.contains("backend: Claude Code")
                && stdout.contains("Inline assist and commit messages require Codex"),
            "{stdout}"
        );
    }
}
