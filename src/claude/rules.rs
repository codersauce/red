//! Reads Claude Code's permission rules for `Bash`.

use crate::agent_tools::command_rules::{list, Rule, Rules};
use serde_json::Value;

/// Reads the answer to `get_settings`. Allow rules don't count: that answer also holds
/// those of a folder that the user doesn't trust.
pub(crate) fn from_settings(reply: &Value) -> Rules {
    let mut rules = Rules::default();
    let settings = &reply["effective"];
    rules.known = settings.is_object()
        && add(&mut rules, &settings["permissions"]).is_some()
        && add_hooks(&mut rules, &settings["hooks"]["PreToolUse"]).is_some();
    rules
}

fn add(rules: &mut Rules, permissions: &Value) -> Option<()> {
    for (kind, denies) in [("deny", true), ("ask", false)] {
        for rule in list(&permissions[kind])? {
            add_rule(rules, rule.as_str()?, denies);
        }
    }
    Some(())
}

fn add_rule(rules: &mut Rules, text: &str, denies: bool) {
    let (tool, content) = match text.split_once('(') {
        Some((tool, content)) => (tool, Some(content)),
        None => (text, None),
    };
    let tool = tool.trim();
    if Rule::new("", tool).matches("Bash") {
        let pattern = match content {
            None => "*".to_string(),
            Some(content) => {
                let Some(content) = content.strip_suffix(')') else {
                    rules.unclear = true;
                    return;
                };
                match content.strip_suffix(":*") {
                    Some(start) => format!("{start} *"),
                    None => content.to_string(),
                }
            }
        };
        let rules = if denies {
            &mut rules.deny
        } else {
            &mut rules.ask
        };
        rules.push(Rule::new(text, pattern));
    } else if let (true, "Read" | "Edit", Some(path)) = (denies, tool, content) {
        rules.files.push(path.trim_end_matches(')').to_string());
    }
}

/// Red doesn't run the user's hooks, so one that sees Bash commands is a doubt.
fn add_hooks(rules: &mut Rules, hooks: &Value) -> Option<()> {
    for hook in list(hooks)? {
        let matcher = hook["matcher"].as_str().unwrap_or_default();
        // Anything but a list of names is a regular expression.
        let names = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '|' | ',' | ' ');
        rules.unclear |= matcher.is_empty()
            || !matcher.chars().all(names)
            || matcher.split(['|', ',']).any(|name| name.trim() == "Bash");
    }
    Some(())
}
