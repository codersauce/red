//! Exercise the same registry that the command-line and native frontends load.
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

fn red(home: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_red"));
    command.env("XDG_CONFIG_HOME", home).env("HOME", home);
    command
}

fn detect(home: &std::path::Path, name: &str, text: &str) -> Value {
    let mut child = red(home)
        .args(["language", "detect", "--json", "--name", name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn cli_shows_the_difference_between_detection_and_available_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = detect(home, "ghostty/config", "\n\n\n\n# header");
    assert_eq!(config["filetype"], "conf");
    assert_eq!(config["origin"], "fallback");
    assert_eq!(config["fallback"], true);
    assert_eq!(config["highlighter"], "conf");
    let none = detect(home, "ghostty/config", "\n\n\n\n\n# header");
    assert!(none["filetype"].is_null());
    assert!(none["highlighter"].is_null());
    let perl = detect(home, "script", "#!/usr/bin/env perl");
    assert_eq!(perl["filetype"], "perl");
    assert!(perl["highlighter"].is_null());
    let jsx = detect(home, "button.jsx", "");
    assert_eq!(jsx["filetype"], "javascriptreact");
    assert_eq!(jsx["highlighter"], "jsx");
}

#[test]
fn configured_callbacks_use_captures_and_can_decline_without_access_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    std::fs::create_dir(home.join("red")).unwrap();
    let config = home.join("red/config.toml");
    std::fs::write(
        &config,
        r#"
[[filetypes.rules]]
pattern = '(.+)[.]custom'
priority = 4
filetype = "conf"
callback = '''
assert(os == nil and io == nil and red == nil and require == nil and load == nil)
assert(#contents <= 16384 and #captures == 1)
if captures[1] == "slow" then while true do end end
if contents == "force" then return "toml" end
return captures[1] == "settings"
'''
[[filetypes.rules]]
pattern = '.*[.]custom'
filetype = "markdown"
"#,
    )
    .unwrap();
    assert_eq!(
        detect(home, "settings.custom", &"x".repeat(20_000))["filetype"],
        "conf"
    );
    assert_eq!(detect(home, "example.custom", "force")["filetype"], "toml");
    assert_eq!(
        detect(home, "example.custom", "other")["filetype"],
        "markdown"
    );
    assert_eq!(detect(home, "slow.custom", "other")["filetype"], "markdown");
    std::fs::write(
        &config,
        "[[filetypes.rules]]\npattern = '.*'\nfiletype = 'conf'\ncallback = 'if then'\n",
    )
    .unwrap();
    let output = red(home).arg("--check-config").output().unwrap();
    assert!(!output.status.success());
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(message.contains("filetypes"), "{message}");
}
