//! Non-interactive validation of the embedded themes and bundled Lua plugin corpus.
//!
//! Self-check constructs production-equivalent plugin snapshots without entering raw
//! terminal mode, activates every configured bundled plugin, and reports quarantine
//! status. It also runs a command in a terminal window's engine. It is a packaging and
//! release diagnostic; it does not inspect user-installed plugins or mutate user
//! configuration.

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

/// How long the command in the terminal may take. The updater gives the whole
/// self-check 30 seconds.
#[cfg(feature = "terminal")]
const TERMINAL_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

pub struct SelfCheckReport {
    pub plugins: BTreeMap<String, PluginStatus>,
    pub terminal: TerminalStatus,
}

/// Whether terminal windows work here. A failure does not fail the self-check, because
/// installers and the updater run it too, and Red is useful on a system that has no
/// terminal devices to give. The builds that must have terminals look for `active`.
#[derive(Debug, PartialEq, Eq)]
pub enum TerminalStatus {
    Active,
    Failed(String),
    NotInBuild,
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
            .chain([self.render_terminal(use_color)])
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_terminal(&self, use_color: bool) -> String {
        let (color, status) = match &self.terminal {
            TerminalStatus::Active => (GREEN, "active".to_string()),
            TerminalStatus::Failed(error) => (RED, format!("failed ({error})")),
            TerminalStatus::NotInBuild => (DIM, "not in this build".to_string()),
        };
        format!(
            "{}: {}",
            paint(DIM, "terminal", use_color),
            paint(color, &status, use_color)
        )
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
    Ok(SelfCheckReport {
        plugins,
        terminal: check_terminal().await,
    })
}

#[cfg(not(feature = "terminal"))]
async fn check_terminal() -> TerminalStatus {
    TerminalStatus::NotInBuild
}

#[cfg(feature = "terminal")]
async fn check_terminal() -> TerminalStatus {
    // The text differs from the command, so it can only come from running it.
    let (shell, command) = if cfg!(windows) {
        let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        (shell, "echo red-^terminal")
    } else {
        ("/bin/sh".to_string(), "printf 'red-%s' terminal")
    };
    match run_in_terminal(shell, command, TERMINAL_LIMIT).await {
        Ok(text) if text.trim() == "red-terminal" => TerminalStatus::Active,
        Ok(text) => TerminalStatus::Failed(format!("unexpected output {text:?}")),
        // One line, because release CI reads the report by lines.
        Err(error) => TerminalStatus::Failed(format!("{error:#}").replace('\n', " ")),
    }
}

/// Runs a command in a terminal of its own and returns the text on its screen.
#[cfg(feature = "terminal")]
async fn run_in_terminal(
    shell: String,
    command: &'static str,
    limit: std::time::Duration,
) -> anyhow::Result<String> {
    use crate::embedded_terminal::{ScreenOptions, SpawnOptions, TerminalSession};

    let deadline = std::time::Instant::now() + limit;
    let run = move || {
        let mut session = TerminalSession::spawn(SpawnOptions {
            shell,
            command: Some(command.to_string()),
            cwd: std::env::temp_dir(),
            screen: ScreenOptions {
                cols: 80,
                rows: 24,
                scrollback_lines: 100,
                colors: Default::default(),
            },
            for_agent: false,
        })?;
        while std::time::Instant::now() < deadline {
            if let Some(status) = session.pump().exited {
                anyhow::ensure!(status.code == 0, "the command ended with {}", status.code);
                return Ok(session.transcript()?.text);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        anyhow::bail!("no answer within {limit:?}")
    };
    // A thread of its own, not the runtime's: the runtime would wait for it at the end,
    // and the system can block while it opens the terminal.
    let (done, result) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("terminal-check".to_string())
        .spawn(move || {
            let _ = done.send(run());
        })?;
    tokio::time::timeout(limit + std::time::Duration::from_secs(1), result)
        .await
        .map_err(|_| anyhow::anyhow!("could not open a terminal within {limit:?}"))?
        .map_err(|_| anyhow::anyhow!("the terminal crashed"))?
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

    #[cfg(feature = "terminal")]
    mod terminal {
        use super::super::*;
        use std::time::{Duration, Instant};

        #[cfg(unix)]
        #[tokio::test]
        async fn a_command_that_hangs_is_reported_in_time() {
            let started = Instant::now();
            let limit = Duration::from_millis(300);
            let error = run_in_terminal("/bin/sh".to_string(), "sleep 60", limit)
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "no answer within 300ms");
            assert!(started.elapsed() < Duration::from_secs(30));
        }

        #[tokio::test]
        async fn a_shell_that_does_not_start_is_reported() {
            let shell = "/no/such/shell".to_string();
            assert!(run_in_terminal(shell, "", TERMINAL_LIMIT).await.is_err());
        }

        #[test]
        fn a_failure_is_one_line_that_ci_can_tell_from_success() {
            let report = |terminal| {
                let plugins = BTreeMap::from([("git".to_string(), PluginStatus::Active)]);
                SelfCheckReport { plugins, terminal }.format()
            };
            assert_eq!(
                report(TerminalStatus::Active),
                "plugin git: active\nterminal: active"
            );
            assert_eq!(
                report(TerminalStatus::Failed("no device".to_string())),
                "plugin git: active\nterminal: failed (no device)"
            );
            assert_eq!(
                report(TerminalStatus::NotInBuild),
                "plugin git: active\nterminal: not in this build"
            );
        }
    }
}
