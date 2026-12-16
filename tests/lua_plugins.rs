//! Exercise the author workflow from the shipped executable. Every invocation
//! starts outside the checkout and uses its own configuration.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn red(dir: &Path, args: &[&str]) -> Output {
    let binary =
        std::env::var_os("CARGO_BIN_EXE_red").unwrap_or_else(|| env!("CARGO_BIN_EXE_red").into());
    Command::new(binary)
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env_remove("RED_RUNTIME")
        .arg("plugin")
        .args(args)
        .output()
        .unwrap()
}
fn ok(dir: &Path, args: &[&str]) -> String {
    let out = red(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn data(dir: &Path, args: &[&str]) -> Value {
    let result = ok(dir, args);
    let mut v: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["ok"], true);
    v["data"].take()
}

#[test]
fn examples_run_in_the_installed_editor_without_checkout_assets() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for template in ok(dir, &["example"]).lines() {
        let path = format!("demo-{template}");
        ok(dir, &["new", &path, "--template", template]);
        ok(dir, &["check", &path]);
        let result = data(dir, &["test", &path, "--json"]);
        assert!(result["passed"].as_u64().unwrap() > 0);
    }
    let r = data(
        dir,
        &[
            "try",
            "demo-picker",
            "DemoPicker",
            "--fixture",
            "demo-picker/tests/two-buffers.json",
            "--json",
        ],
    );
    assert_eq!(r["active"], "snow.lua");
    assert_eq!(r["text"], "雪");
    assert_eq!(
        r["calls"],
        serde_json::json!(["GetEditorInfo", "OpenPicker", "OpenBufferById"])
    );
    ok(dir, &["install", "--path", "demo-picker"]);
    assert!(ok(dir, &["list"]).contains("demo-picker"));
    for (name, count) in [("@git", 17), ("@neotree", 9)] {
        assert_eq!(
            data(dir, &["test", name, "--json"])["passed"],
            count,
            "{name}"
        );
    }
}

#[test]
fn calls_are_discoverable_and_bad_drafts_report_the_offending_line() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let s = data(dir, &["api", "describe", "DocumentApply", "--json"]);
    assert_eq!(s["symbol"], "documents.apply");
    assert_eq!(s["suspends"], true);
    assert_eq!(s["params"][0]["ty"], "RedApply");
    ok(dir, &["new", "sample"]);
    fs::write(dir.join("sample/init.lua"),"local red = require 'red'\nred.command {name='Jump',run=function(ctx)\n  ctx.buffers.opne(4)\nend}\n").unwrap();
    let out = red(dir, &["check", "sample", "--json"]);
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["diagnostic"]["line"], 3);
    assert!(v["diagnostic"]["message"]
        .as_str()
        .unwrap()
        .contains("buffers.open"));
}

#[test]
fn try_refuses_live_programs_and_handles_typed_args() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    ok(dir, &["new", "check-git", "--template", "process"]);
    assert!(!red(dir, &["try", "check-git", "CheckGit"]).status.success());
    ok(dir, &["new", "count", "--template", "agent"]);
    let answer = data(dir, &["try", "count", "Count", "dirty=true", "--json"]);
    assert_eq!(answer["result"], 0);
    for value in ["dyrti=1", "dirty=1"] {
        assert!(!red(dir, &["try", "count", "Count", value]).status.success());
    }
}

#[test]
fn skill_setup_is_idempotent_and_preserves_edited_files() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let install = ["skill", "setup", "--dir", "skills"];
    ok(dir, &install);
    let author = dir.join("skills/red-plugin-author/SKILL.md");
    let port = dir.join("skills/red-plugin-port/SKILL.md");
    assert!(fs::read_to_string(&port)
        .unwrap()
        .contains("red plugin skill show port"));
    fs::write(&author, "edited").unwrap();
    ok(dir, &install);
    ok(dir, &["skill", "remove", "--dir", "skills"]);
    assert_eq!(fs::read_to_string(&author).unwrap(), "edited");
    assert!(!port.exists());
}

#[test]
fn skill_setup_adds_claude_code_launchers_when_claude_code_is_set_up() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let setup = |claude_config: Option<&Path>| {
        let binary = std::env::var_os("CARGO_BIN_EXE_red")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_red").into());
        let mut command = Command::new(binary);
        command
            .current_dir(dir)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env_remove("RED_RUNTIME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .args(["plugin", "skill", "setup"]);
        if let Some(path) = claude_config {
            command.env("CLAUDE_CONFIG_DIR", path);
        }
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let author = |root: &Path| root.join("skills/red-plugin-author/SKILL.md");

    // Without Claude Code, only the shared agents directory gets launchers.
    setup(None);
    assert!(author(&home.join(".agents")).exists());
    assert!(!home.join(".claude").exists());

    // Once Claude Code is set up, its skill directory gets them too.
    fs::create_dir(home.join(".claude")).unwrap();
    setup(None);
    assert!(fs::read_to_string(author(&home.join(".claude")))
        .unwrap()
        .contains("red plugin skill show author"));

    // CLAUDE_CONFIG_DIR replaces ~/.claude.
    let custom = dir.join("claude-config");
    fs::create_dir(&custom).unwrap();
    setup(Some(&custom));
    assert!(author(&custom).exists());
}

#[test]
fn every_bundled_plugin_has_an_executable_example() {
    let tmp = tempfile::tempdir().unwrap();
    let base: toml::Value = toml::from_str(include_str!("../default_config.toml")).unwrap();
    for (name, file) in base["plugins"].as_table().unwrap() {
        assert!(file.as_str().unwrap().ends_with(".lua"));
        let target = format!("@{name}");
        let result = data(tmp.path(), &["test", &target, "--json"]);
        assert!(result["passed"].as_u64().unwrap() > 0);
    }
}
