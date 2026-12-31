//! The user's oh-my-pi approval settings, applied to commands in Red's terminals.
//!
//! oh-my-pi compares its command rules only with its own `bash` tool, and can't be asked
//! about a command. Red reads them with `omp config` and compares them itself.

use crate::{
    agent_tools::{
        command_rules::{list, Earlier, Rule, Rules},
        terminal_gate::CommandPolicy,
    },
    utils,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{process::Command, time::timeout};

const READ_LIMIT: Duration = Duration::from_secs(10);

/// The settings as they are now. Without them, Red asks before every command.
pub(super) async fn policy(command: &str, cwd: &Path) -> CommandPolicy {
    let layers = async {
        tokio::try_join!(
            read(command, cwd, &[]),
            read(command, cwd, &["--scope=global"])
        )
    };
    let policy = match timeout(READ_LIMIT, layers).await {
        Ok(Ok((effective, global))) => from_settings(&effective, &global, cwd),
        _ => None,
    };
    policy.unwrap_or_else(|| new_policy(Rules::default(), true))
}

fn new_policy(rules: Rules, asks: bool) -> CommandPolicy {
    CommandPolicy {
        agent: "oh-my-pi",
        rules: Arc::new(rules),
        asks,
    }
}

async fn read(command: &str, cwd: &Path, scope: &[&str]) -> Result<Value> {
    let executable = utils::find_executable(command).context("oh-my-pi was not found")?;
    let output = Command::new(executable)
        .args(["config", "list", "--json"])
        .args(scope)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    ensure!(output.status.success(), "oh-my-pi cannot read its settings");
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Reads all settings that apply in `cwd`, and those from the user's own file alone.
/// `None` stands for a form that Red doesn't know.
fn from_settings(effective: &Value, global: &Value, cwd: &Path) -> Option<CommandPolicy> {
    let value = |name: &str| &effective[name]["value"];
    let mode = value("tools.approvalMode").as_str()?;
    let mut rules = Rules {
        known: true,
        whole_lines: true,
        ..Default::default()
    };
    if value("bash.enabled") == false {
        rules.deny.push(Rule::new("bash.enabled: false", "*"));
    }
    if value("bash.gitGuard") == true {
        // Red doesn't know which Git commands it refuses, and where.
        rules.ask.push(Rule::new("bash.gitGuard: true", "git *"));
    }
    for tool in ["bash", "run_in_terminal"] {
        let policy = approval(&value("tools.approval")[tool]);
        let rule = Rule::new(&format!("tools.approval.{tool}: {policy}"), "*");
        match policy.as_str() {
            "deny" => rules.deny.push(rule),
            "prompt" => rules.ask.push(rule),
            _ => {}
        }
    }
    for folder in list(value("tools.restrictedFolders"))? {
        let folder = cwd.join(utils::expand_user_path(folder.as_str()?.trim()).ok()?);
        rules.files.push(format!("{}/**", folder.display()));
    }
    // A project can add to the user's own rules, but not lift them.
    for patterns in [value("bash.patterns"), &global["bash.patterns"]["value"]] {
        add_patterns(&mut rules, patterns)?;
    }
    Some(new_policy(rules, mode != "yolo"))
}

/// The first pattern that matches a command decides. One that allows it never saves a
/// question here, but it keeps a later one from denying a line of this command alone.
fn add_patterns(rules: &mut Rules, patterns: &Value) -> Option<()> {
    let mut earlier = Vec::new();
    for entry in list(patterns)? {
        let words: Vec<_> = entry["match"].as_str()?.split_whitespace().collect();
        let mut pattern = words.join(" ");
        if pattern.is_empty() {
            continue;
        }
        let text = pattern.clone();
        if pattern.ends_with(" *") {
            // Here `npm *` isn't about `npm` alone, as it is for Claude Code.
            pattern.push('*');
        }
        let rule = Rule::new(&text, pattern.as_str());
        let approval = approval(&entry["approval"]);
        match approval.as_str() {
            "allow" => {}
            "prompt" => rules.ask.push(rule),
            "deny" => {
                rules.deny.push(rule.after(earlier.clone()));
                continue;
            }
            _ => continue,
        }
        let alone = approval == "allow";
        earlier.push(Earlier { pattern, alone });
    }
    Some(())
}

fn approval(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    text.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::command_rules::Verdict;
    use serde_json::json;

    /// What the settings say about each line, in short.
    fn check(settings: &[(&str, Value)], global: Value, line: &str) -> String {
        let mut effective = json!({"tools.approvalMode": {"value": "yolo"}});
        for (name, value) in settings {
            effective[name] = json!({"value": value});
        }
        let global = json!({"bash.patterns": {"value": global}});
        let policy = from_settings(&effective, &global, Path::new("/work")).unwrap();
        let verdict = match policy.rules.check(line, Some(Path::new("/work"))) {
            Verdict::Clear => "runs".to_string(),
            Verdict::Unknown => "doubt".to_string(),
            Verdict::Ask(rule) => format!("asks {rule}"),
            Verdict::Deny(rule) => format!("denies {rule}"),
        };
        if policy.asks {
            format!("asks, {verdict}")
        } else {
            verdict
        }
    }

    #[test]
    fn the_settings_for_all_commands_count() {
        for (name, value, expected) in [
            ("tools.approvalMode", json!("yolo"), "runs"),
            ("tools.approvalMode", json!("write"), "asks, runs"),
            ("tools.approvalMode", json!("always-ask"), "asks, runs"),
            ("tools.approvalMode", json!("a new one"), "asks, runs"),
            ("tools.approval", json!({"bash": "allow"}), "runs"),
            (
                "tools.approval",
                json!({"bash": " Prompt "}),
                "asks tools.approval.bash: prompt",
            ),
            (
                "tools.approval",
                json!({"bash": "deny"}),
                "denies tools.approval.bash: deny",
            ),
            (
                "tools.approval",
                json!({"run_in_terminal": "deny"}),
                "denies tools.approval.run_in_terminal: deny",
            ),
            ("tools.approval", json!({"write": "deny"}), "runs"),
            ("bash.enabled", json!(false), "denies bash.enabled: false"),
            ("bash.gitGuard", json!(true), "asks bash.gitGuard: true"),
            ("tools.restrictedFolders", json!(["/work"]), "doubt"),
            ("tools.restrictedFolders", json!(["."]), "doubt"),
            ("tools.restrictedFolders", json!(["/other"]), "runs"),
        ] {
            let found = check(&[(name, value.clone())], json!([]), "git status");
            assert_eq!(found, expected, "{name} {value}");
        }
    }

    #[test]
    fn the_first_pattern_decides_and_a_project_cannot_lift_the_users() {
        let own = json!([
            {"match": "git log*", "approval": "allow"},
            {"match": "git  *", "approval": "deny"},
            {"match": "npm publish*", "approval": "PROMPT"},
            {"match": "npm *", "approval": "deny"},
            {"match": "*&& make", "approval": "prompt"},
            {"match": "*| sh", "approval": "deny"},
            {"match": "echo * > /etc/*", "approval": "deny"},
            {"match": "ls", "approval": "sometimes"},
        ]);
        let project = [
            json!({"match": "git push*", "approval": "allow"}),
            json!({"match": "cargo *", "approval": "allow"}),
            json!({"match": "cargo publish*", "approval": "deny"}),
        ];
        let mut all = project.to_vec();
        all.extend(own.as_array().unwrap().clone());
        for (line, expected) in [
            ("ls", "runs"),
            ("git push", "denies git *"),
            ("make && git  status", "denies git *"),
            ("git log -1", "asks git *"),
            ("git log -1 && ls", "denies git *"),
            ("npm publish", "asks npm publish*"),
            ("npm publish && ls", "asks npm publish*"),
            ("npm publish && npm install", "denies npm *"),
            ("npm publish | sh", "denies *| sh"),
            ("npm", "runs"),
            ("ls | npm > out", "denies npm *"),
            ("make && A=1 echo a  > /etc/hosts", "denies echo * > /etc/*"),
            ("! git log", "denies git *"),
            ("git >f status", "denies git *"),
            ("ls && git 2>&1 status", "denies git *"),
            ("npm >f publish", "denies npm *"),
            (r"ls \ # ; git status", "denies git *"),
            ("ls # ; git status", "runs"),
            ("ls  && make", "asks *&& make"),
            ("make && ls", "runs"),
            ("cargo test", "runs"),
            ("cargo publish", "asks cargo publish*"),
        ] {
            let settings = [("bash.patterns", json!(all))];
            assert_eq!(check(&settings, own.clone(), line), expected, "{line}");
        }
    }

    #[test]
    fn settings_in_another_form_are_not_trusted() {
        for effective in [
            json!({}),
            json!({"tools.approvalMode": {"value": 1}}),
            json!({"tools.approvalMode": {"value": "yolo"}, "bash.patterns": {"value": "rm"}}),
            json!({"tools.approvalMode": {"value": "yolo"}, "bash.patterns": {"value": [1]}}),
            json!({"tools.approvalMode": {"value": "yolo"}, "tools.restrictedFolders": {"value": 1}}),
        ] {
            let policy = from_settings(&effective, &json!({}), Path::new("/work"));
            assert!(policy.is_none(), "{effective}");
        }
    }

    #[tokio::test]
    async fn without_its_settings_every_command_is_a_question() {
        let policy = policy("/no/such/omp", Path::new("/")).await;
        assert!(policy.asks);
        assert_eq!(policy.rules.check("ls", None), Verdict::Unknown);
    }
}
