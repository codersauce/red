use std::process::Command;

#[test]
fn first_launch_creates_config_directory_before_opening_default_log() {
    let config_home = tempfile::tempdir().unwrap();
    let config_dir = config_home.path().join("red");

    // Resuming with an empty store exits after opening the log, before terminal setup.
    let output = Command::new(env!("CARGO_BIN_EXE_red"))
        .arg("--resume")
        .env("XDG_CONFIG_HOME", config_home.path())
        .output()
        .unwrap();

    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("no session snapshots found"), "{error}");
    assert!(config_dir.join("red.log").is_file());
    assert!(!config_dir.join("config.toml").exists());
}
