use super::*;
use serde_json::{json, Value};
use std::fs;

pub(super) struct Template {
    pub name: &'static str,
    pub code: &'static str,
    pub(super) test: &'static str,
    command: Option<&'static str>,
}

macro_rules! template {
    ($name:literal, $cmd:expr) => {
        Template {
            name: $name,
            code: include_str!(concat!("../lua/templates/", $name, ".lua")),
            test: include_str!(concat!("../lua/templates/", $name, ".test.lua")),
            command: $cmd,
        }
    };
}

pub(super) const TEMPLATES: &[Template] = &[
    template!("command", Some("SayHello")),
    template!("picker", Some("JumpBuffer")),
    template!("edit", Some("MarkDocument")),
    template!("debounce", None),
    template!("process", Some("GitVersion")),
    template!("model", Some("SuggestMessage")),
    template!("agent", Some("CountBuffers")),
];

pub(super) fn find(name: &str) -> Result<&'static Template> {
    TEMPLATES.iter().find(|t| t.name == name).with_context(|| {
        format!(
            "unknown template {name}. Choose {}",
            TEMPLATES
                .iter()
                .map(|t| t.name)
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

pub(super) fn create(path: &Path, name: &str) -> Result<Value> {
    let t = find(name)?;
    let id = path
        .file_name()
        .and_then(|f| f.to_str())
        .context("expected a new directory name")?;
    super::super::package::PluginId::parse(id)?;
    ensure!(!path.exists(), "{} already exists", path.display());
    let title = id
        .split(['-', '_'])
        .filter_map(|s| {
            let mut chars = s.chars();
            Some(format!(
                "{}{}",
                chars.next()?.to_uppercase(),
                chars.as_str()
            ))
        })
        .collect::<Vec<_>>()
        .join(" ");
    let command = title.replace(' ', "");
    let adapt = |text: &str| {
        t.command
            .map_or_else(|| text.to_owned(), |old| text.replace(old, &command))
    };
    let root = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(root)?;
    let staged = tempfile::tempdir_in(root)?;
    let base = staged.path();
    let manifest=format!("[plugin]\nid = {id:?}\nname = {title:?}\nversion = \"0.1.0\"\nred_api = \"^0.23.0\"\nentry = \"init.lua\"\n");
    fs::write(base.join(PLUGIN_MANIFEST_FILE), manifest)?;
    fs::write(base.join("init.lua"), adapt(t.code))?;
    fs::create_dir(base.join("tests"))?;
    fs::write(base.join("tests/main.lua"), adapt(t.test))?;
    if t.name == "picker" {
        fs::write(
            base.join("tests/two-buffers.json"),
            include_str!("../lua/templates/two-buffers.json"),
        )?;
    }
    // The generated plugin stays portable: LuaLS reads declarations from the
    // project's ignored cache, and sdk export can refresh them after an upgrade.
    fs::create_dir(base.join(".red-sdk"))?;
    fs::write(base.join(".red-sdk/red.lua"), catalog::declarations())?;
    fs::write(base.join(".gitignore"), ".red-sdk/\n")?;
    fs::write(base.join(".luarc.json"),"{\n  \"runtime.version\": \"Lua 5.5\",\n  \"workspace.library\": [\".red-sdk\"],\n  \"workspace.checkThirdParty\": false\n}\n")?;
    fs::rename(base, path)?;
    Ok(
        json!({"path":path,"template":name,"command":t.command.map(|_|command),"next":format!("red plugin test {}",path.display())}),
    )
}
