//! Non-interactive validation of the embedded themes and bundled Lua plugin corpus.
//!
//! Self-check constructs production-equivalent plugin snapshots without entering raw
//! terminal mode, activates every configured bundled plugin, and reports quarantine
//! status. It is a packaging and release diagnostic; it does not inspect user-installed
//! plugins or mutate user configuration.

use crate::{
    assets,
    buffer::Buffer,
    cli_style::{paint, DIM, GREEN, RED, YELLOW},
    config::Config,
    editor::Editor,
    lsp::LspManager,
    plugin::{PluginRegistry, PluginStatus, Runtime},
    theme::parse_vscode_theme_contents,
};
use std::collections::BTreeMap;

pub struct SelfCheckReport {
    pub plugins: BTreeMap<String, PluginStatus>,
}

impl SelfCheckReport {
    #[must_use]
    pub fn format(&self) -> String {
        self.render(false)
    }

    /// Formats the report, coloring each status when `use_color` is set. The
    /// visible text is identical either way: release CI greps these lines.
    #[must_use]
    pub fn render(&self, use_color: bool) -> String {
        self.plugins
            .iter()
            .map(|(name, status)| {
                format!(
                    "{} {name}: {}",
                    paint(DIM, "plugin", use_color),
                    paint(status_color(status), status_label(status), use_color)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn status_label(status: &PluginStatus) -> &str {
    match status {
        PluginStatus::Pending => "pending",
        PluginStatus::Active => "active",
        PluginStatus::ActiveWithReloadError { .. } => "active (reload rejected)",
        PluginStatus::Disabled => "disabled",
        PluginStatus::Quarantined { .. } => "quarantined",
    }
}

fn status_color(status: &PluginStatus) -> &'static str {
    match status {
        PluginStatus::Active => GREEN,
        PluginStatus::Pending | PluginStatus::ActiveWithReloadError { .. } => YELLOW,
        PluginStatus::Disabled => DIM,
        PluginStatus::Quarantined { .. } => RED,
    }
}

pub async fn run() -> anyhow::Result<SelfCheckReport> {
    run_with_typecheck(true).await
}

/// Exercise the configured bundled plugins using the CLI validation setting.
pub async fn run_with_typecheck(typecheck: bool) -> anyhow::Result<SelfCheckReport> {
    let mut config = Config::from_user_toml_with_overrides("", &[])?;

    let themes = assets::bundled_theme_files();
    anyhow::ensure!(!themes.is_empty(), "no bundled themes were found");
    for (file, contents) in themes {
        parse_vscode_theme_contents(contents)
            .map_err(|error| anyhow::anyhow!("failed to parse bundled theme {file}: {error}"))?;
    }

    let mut registry = PluginRegistry::new();
    for (name, file) in &config.plugins {
        let specifier = assets::bundled_plugin_specifier(file)
            .ok_or_else(|| anyhow::anyhow!("default plugin {name} is not bundled: {file}"))?;
        registry.add(name, &specifier);
    }

    let theme_contents = assets::bundled_theme(&config.theme)
        .ok_or_else(|| anyhow::anyhow!("default theme is not bundled: {}", config.theme))?;
    let theme = parse_vscode_theme_contents(theme_contents)?;
    let permissions = std::mem::take(&mut config.plugin_permissions);
    let lsp = Box::new(LspManager::new(config.lsp.clone()));
    let editor = Editor::with_size(
        lsp,
        80,
        24,
        config,
        theme,
        vec![Buffer::new(None, String::new())],
    )?;

    let mut runtime = Runtime::try_new_with_permissions(permissions)?;
    runtime.set_typecheck_enabled(typecheck);
    editor.refresh_plugin_snapshots(&mut runtime, true, true, true)?;
    registry.initialize_all(&mut runtime).await?;
    let plugins = registry
        .statuses()
        .iter()
        .map(|(name, status)| (name.clone(), status.clone()))
        .collect::<BTreeMap<_, _>>();
    let inactive = plugins
        .iter()
        .filter(|(_, status)| !matches!(status, PluginStatus::Active))
        .map(|(name, status)| match status {
            PluginStatus::Quarantined { diagnostic, .. }
            | PluginStatus::ActiveWithReloadError { diagnostic, .. } => {
                format!("{name} ({}: {diagnostic})", status_label(status))
            }
            _ => format!("{name} ({})", status_label(status)),
        })
        .collect::<Vec<_>>();
    anyhow::ensure!(!plugins.is_empty(), "no bundled plugins were found");
    anyhow::ensure!(
        inactive.is_empty(),
        "bundled plugins failed activation: {}",
        inactive.join(", ")
    );
    Ok(SelfCheckReport { plugins })
}

#[cfg(test)]
mod tests {
    use crate::plugin::host::ACTION_DISPATCHER;

    #[tokio::test]
    async fn bundled_runtime_initializes_with_production_snapshots() {
        while ACTION_DISPATCHER.try_recv_request().is_some() {}

        for check in [true, false] {
            let result = super::run_with_typecheck(check).await;
            while ACTION_DISPATCHER.try_recv_request().is_some() {}
            result.unwrap();
        }
    }
}
