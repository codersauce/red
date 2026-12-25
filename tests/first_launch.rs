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

#[cfg(unix)]
#[test]
fn a_start_without_a_terminal_leaves_no_session_to_resume() {
    use std::os::unix::process::CommandExt as _;
    let home = tempfile::tempdir().unwrap();
    let run = |argument: &str, term: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_red"));
        command
            .arg(argument)
            .env("TERM", term)
            .current_dir(home.path())
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .stdin(std::process::Stdio::null());
        // A new session has no controlling terminal that Red could use instead.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()?;
                Ok(())
            });
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        String::from_utf8_lossy(&output.stderr).into_owned()
    };

    // With a known terminal type, Red gets a default size and fails only later.
    for term in ["", "xterm-256color"] {
        let error = run("notes.txt", term);
        assert!(error.contains("Red needs a terminal"), "{term}: {error}");
    }
    let error = run("--resume", "xterm-256color");
    assert!(error.contains("no session snapshots found"), "{error}");
}

#[cfg(unix)]
#[test]
fn completions_end_quietly_when_the_reader_closes_the_pipe() {
    let home = tempfile::tempdir().unwrap();
    for shell in ["bash", "zsh", "fish"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_red"))
            .args(["completions", shell])
            .env("XDG_CONFIG_HOME", home.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let output = child.wait_with_output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{shell}: {error}");
        assert_eq!(error, "", "{shell}");
    }
}
