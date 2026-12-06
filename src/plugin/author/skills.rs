use super::*;
use serde_json::{json, Value};
use std::fs;

const GUIDES: &[(&str, &str)] = &[
    (
        "author",
        include_str!("../../../.agents/skills/red-plugin-author/SKILL.md"),
    ),
    (
        "port",
        include_str!("../../../.agents/skills/red-plugin-port/SKILL.md"),
    ),
    (
        "use",
        include_str!("../../../.agents/skills/red-plugin-use/SKILL.md"),
    ),
];

pub(super) fn show(name: &str) -> Result<&'static str> {
    let name = name.trim_start_matches("red-plugin-");
    GUIDES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|x| x.1)
        .context("choose author, port or use")
}

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Setup,
    Status,
    Remove,
}

/// Skill directories to manage: `--dir`, or `~/.agents/skills` plus Claude Code's
/// skill directory when Claude Code is set up (`$CLAUDE_CONFIG_DIR` or `~/.claude`).
fn skill_dirs(root: &Option<PathBuf>) -> Result<Vec<PathBuf>> {
    if let Some(root) = root {
        return Ok(vec![root.clone()]);
    }
    let home = std::env::home_dir().context("cannot find skill directory, pass --dir")?;
    let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"));
    let mut dirs = vec![home.join(".agents/skills")];
    if claude.is_dir() {
        dirs.push(claude.join("skills"));
    }
    Ok(dirs)
}

pub(super) fn manage(op: Operation, root: &Option<PathBuf>) -> Result<Value> {
    let mut result = Vec::new();
    for dir in skill_dirs(root)? {
        manage_dir(op, &dir, &mut result)?;
    }
    Ok(json!(result))
}

fn manage_dir(op: Operation, dir: &std::path::Path, result: &mut Vec<Value>) -> Result<()> {
    for (name, guide) in GUIDES {
        let guide = guide.replace("\r\n", "\n");
        let (front, _) = guide
            .split_once("\n---\n")
            .with_context(|| format!("missing front matter in the embedded {name} guide"))?;
        let stub = format!(
            "{front}\n---\n\nRun `red plugin skill show {name}` and follow the guide from the target Red binary.\n"
        );
        let path = dir.join(format!("red-plugin-{name}")).join("SKILL.md");
        let state = if path.is_symlink() || path.parent().unwrap().is_symlink() {
            "custom"
        } else {
            match fs::read_to_string(&path) {
                Ok(contents) if contents == stub => "installed",
                Ok(_) => "custom",
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent",
                Err(e) => return Err(e.into()),
            }
        };
        let status = match (op, state) {
            (Operation::Setup, "absent") => {
                use std::io::Write;
                fs::create_dir_all(path.parent().unwrap())?;
                fs::File::create_new(&path)?.write_all(stub.as_bytes())?;
                "installed"
            }
            (Operation::Remove, "installed") => {
                fs::remove_file(&path)?;
                let _ = fs::remove_dir(path.parent().unwrap());
                "removed"
            }
            _ => state,
        };
        result.push(json!({"name":name,"status":status,"path":path}));
    }
    Ok(())
}
