//! Exercises Lua drafts with the normal detached editor and controlled services.
//! The CLI starts this driver in a disposable workspace.
use crate::{
    assets,
    buffer::Buffer,
    config::Config,
    editor::{DetachedEditorCore, Editor},
    headless::{InputEvent, KeyCode, KeyKind},
    lsp::LspManager,
    plugin::PluginStatus,
    theme::parse_vscode_theme_contents,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Component, Path};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Fixture {
    buffers: Vec<InputBuffer>,
    pub command: Option<String>,
    pub args: Value,
    steps: Vec<Step>,
    defer: Vec<String>,
    processes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputBuffer {
    name: String,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Step {
    Process {
        process: String,
        value: Value,
    },
    Key {
        key: String,
    },
    Command {
        command: String,
        #[serde(default)]
        args: Value,
    },
    Event {
        event: String,
        #[serde(default)]
        payload: Value,
    },
    Reply {
        reply: String,
        index: Option<usize>,
        value: Value,
    },
    Advance {
        advance_ms: u64,
    },
    Reload {
        reload: bool,
    },
}

async fn settle(core: &mut DetachedEditorCore) -> Result<()> {
    // The editor drains synchronous effects, including responses and actions,
    // from its dispatcher. Deferred and timed responses need explicit steps.
    core.service_background().await?;
    for (owner, status) in core.editor.plugin_registry.statuses() {
        if let PluginStatus::Quarantined { diagnostic, .. } = status {
            bail!("{owner}: {diagnostic}")
        }
    }
    core.editor.render(&mut core.render_buffer)?;
    Ok(())
}

fn invoke(core: &mut DetachedEditorCore, command: &str, args: Value) -> Result<()> {
    let args = if args.is_null() { json!("") } else { args };
    core.runtime.try_command(command, args)
}

pub(crate) async fn run(name: &str, path: &str, source: &str, input: Fixture) -> Result<Value> {
    ensure!(
        input.buffers.len() <= 64 && input.steps.len() <= 256,
        "fixture supports 64 buffers and 256 steps"
    );
    let mut config = Config::from_user_toml_with_overrides("", &[])?;
    config.lsp.enabled = false;
    config.disable_ai = true;
    config.plugin_permissions.clear();
    config.plugins.clear();
    let theme = parse_vscode_theme_contents(
        assets::bundled_theme(&config.theme).context("missing default theme")?,
    )?;
    let lsp = Box::new(LspManager::new(config.lsp.clone()));
    let mut buffers = Vec::new();
    for item in input.buffers {
        ensure!(
            Path::new(&item.name)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
                && !item.name.starts_with('~'),
            "buffer names must be workspace relative"
        );
        buffers.push(Buffer::new(Some(item.name), item.text));
    }
    if buffers.is_empty() {
        buffers.push(Buffer::new(None, String::new()))
    }
    let editor = Editor::test_with_size(lsp, 80, 24, config, theme, buffers)?;
    let mut core = Box::pin(DetachedEditorCore::new(editor)).await?;
    core.runtime.start_fixture(&input.defer, input.processes)?;
    core.runtime.load_plugin_at(name, path, source).await?;
    core.runtime.notify("editor:ready", json!({})).await?;
    settle(&mut core).await?;
    if let Some(cmd) = input.command {
        invoke(&mut core, &cmd, input.args)?;
        settle(&mut core).await?;
    }
    for step in input.steps {
        match step {
            Step::Process { process, value } => {
                core.runtime.fixture_process_event(&process, value).await?
            }
            Step::Key { key } => {
                ensure!(
                    core.editor.current_dialog.is_some(),
                    "key {key} requires an open dialog"
                );
                let code = match key.as_str() {
                    "Enter" => KeyCode::Enter,
                    "Escape" | "Esc" => KeyCode::Escape,
                    "Down" => KeyCode::Down,
                    "Up" => KeyCode::Up,
                    "Tab" => KeyCode::Tab,
                    "Backspace" => KeyCode::Backspace,
                    _ if key.chars().count() == 1 => {
                        KeyCode::Character(key.chars().next().unwrap())
                    }
                    _ => bail!("unsupported fixture key {key}"),
                };
                core.input(InputEvent::Key {
                    code,
                    modifiers: vec![],
                    key_kind: KeyKind::Press,
                })
                .await?;
            }
            Step::Command { command, args } => invoke(&mut core, &command, args)?,
            Step::Event { event, payload } => core.runtime.notify(&event, payload).await?,
            Step::Reply {
                reply,
                index,
                value,
            } => {
                let id = core.runtime.reply_id(&reply, index.unwrap_or(1))?;
                core.runtime.resolve_request(id, value).await?;
            }
            Step::Advance { advance_ms } => core.runtime.advance(advance_ms),
            Step::Reload { reload } => {
                if reload {
                    core.runtime.load_plugin_at(name, path, source).await?
                }
            }
        }
        settle(&mut core).await?;
    }
    let mut report = core.runtime.fixture_report();
    let buffer = core.editor.current_buffer();
    report["active"] = json!(buffer.file);
    report["buffer_id"] = json!(buffer.id().as_u64());
    report["revision"] = json!(buffer.revision());
    report["text"] = json!(buffer.contents());
    report["dialog"] = json!(core.editor.current_dialog.is_some());
    report["screen"] = json!(super::render_text_rows(&core.render_buffer));
    core.runtime.deactivate_all().await?;
    Ok(report)
}
