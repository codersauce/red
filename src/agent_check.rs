//! Read-only diagnostics for Red's selected agent backend.

use std::path::PathBuf;

use crate::{agent_backend::ids::BackendKind, claude::launch, omp::launch as omp_launch};
use serde::Serialize;

use crate::{
    cli_style::{paint, BOLD_GREEN, BOLD_RED, DIM, GREEN, YELLOW},
    config::Config,
};

/// Minimum Codex CLI version tested with Red's dynamic-tool app-server contract.
pub const MINIMUM_CODEX_VERSION: &str = "0.144.1";

/// Offline prerequisite report for the selected agent backend.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AgentCheckReport {
    /// Provider configured for the Agent pane.
    pub backend: BackendKind,
    /// Whether agent features are enabled by configuration.
    pub enabled: bool,
    /// Configured executable name or path.
    pub command: String,
    /// Executable resolved from the configured command.
    pub executable: Option<PathBuf>,
    /// Raw version output reported by the installed CLI.
    pub installed_version: Option<String>,
    /// Minimum accepted semantic version.
    pub minimum_version: String,
    /// Human-readable authentication expectation.
    pub authentication: String,
    /// Whether executable discovery and version checks passed.
    pub production_ready: bool,
    /// Actionable findings in display order.
    pub messages: Vec<String>,
}

impl AgentCheckReport {
    #[must_use]
    /// Formats a stable multiline report for terminal output.
    pub fn format(&self) -> String {
        self.render(false)
    }

    #[must_use]
    /// Formats the report, dimming labels and coloring the verdicts when
    /// `use_color` is set. The visible text matches [`Self::format`].
    pub fn render(&self, use_color: bool) -> String {
        let field = |label: &str, value: String| {
            format!("{} {value}", paint(DIM, &format!("{label}:"), use_color))
        };
        let mut lines = vec![
            field(
                "agent support",
                if self.enabled {
                    paint(GREEN, "enabled", use_color)
                } else {
                    paint(YELLOW, "disabled", use_color)
                },
            ),
            field("backend", self.backend.worker().to_string()),
            field("command", self.command.clone()),
            field(
                &format!("minimum {} version", self.backend.name()),
                self.minimum_version.clone(),
            ),
            field("authentication", self.authentication.clone()),
            field(
                "agent-edit readiness",
                if self.production_ready {
                    paint(BOLD_GREEN, "ready", use_color)
                } else {
                    paint(BOLD_RED, "not ready", use_color)
                },
            ),
        ];
        if let Some(executable) = &self.executable {
            lines.push(field("executable", executable.display().to_string()));
        }
        if let Some(version) = &self.installed_version {
            lines.push(field("installed version", version.clone()));
        }
        lines.extend(
            self.messages
                .iter()
                .map(|message| paint(DIM, &format!("- {message}"), use_color)),
        );
        lines.join("\n")
    }
}

#[must_use]
/// Resolves a configured executable without launching or installing it.
pub fn find_executable_on_path(command: &str) -> Option<PathBuf> {
    crate::utils::find_executable(command)
}

/// A directly installed Codex release needs its matching Code Mode host.
/// Scripts (npm, DotSlash, etc.) locate their own package at runtime.
pub(crate) fn missing_code_mode_host(
    executable: &std::path::Path,
    version: &str,
    args: &[impl AsRef<std::ffi::OsStr>],
) -> bool {
    if args.iter().any(|arg| {
        arg.as_ref()
            .to_str()
            .is_some_and(|s| s == "--code-mode-host" || s.starts_with("--code-mode-host="))
    }) {
        return false;
    }
    use std::io::Read;
    if semver::Version::parse(version).map_or(true, |v| v < semver::Version::new(0, 175, 0)) {
        return false;
    }
    let Ok(exe) = executable.canonicalize() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let mut bytes = [0; 4];
    if std::fs::File::open(&exe)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_err()
    {
        return false;
    }
    // Native ELF, PE, or Mach-O binaries. A launcher script is opaque.
    if !(bytes == *b"\x7fELF"
        || bytes.starts_with(b"MZ")
        || matches!(
            u32::from_be_bytes(bytes),
            0xcffaedfe | 0xfeedfacf | 0xcafebabe
        ))
    {
        return false;
    }
    let host = format!("codex-code-mode-host{}", std::env::consts::EXE_SUFFIX);
    ![
        dir.to_owned(),
        dir.join("codex-resources"),
        dir.join("../codex-resources"),
    ]
    .into_iter()
    .any(|base| base.join(&host).is_file())
}

pub(crate) const MISSING_HOST: &str = "Missing codex-code-mode-host. Install the complete matching Codex CLI package and retry. No files were written.";

#[must_use]
/// Performs the offline executable and version readiness check.
///
/// Authentication is intentionally not attempted; the first live app-server session
/// verifies the account.
pub fn run(config: &Config) -> AgentCheckReport {
    let backend = config.agent.backend;
    let codex = config.agent.command.as_deref().unwrap_or("codex");
    let (command, minimum, authentication) = match backend {
        BackendKind::Codex => (
            codex,
            MINIMUM_CODEX_VERSION,
            "installed Codex CLI (`codex login`)",
        ),
        BackendKind::Claude => (
            config.agent.claude_command.as_deref().unwrap_or("claude"),
            launch::MINIMUM_VERSION,
            "installed Claude Code (`claude auth login` or API credentials)",
        ),
        BackendKind::Omp => (
            config.agent.omp_command.as_deref().unwrap_or("omp"),
            omp_launch::MINIMUM_VERSION,
            "installed oh-my-pi (`omp`, then `/login`)",
        ),
    };
    let command = command.to_string();
    if config.disable_ai {
        return AgentCheckReport {
            backend,
            enabled: false,
            command,
            executable: None,
            installed_version: None,
            minimum_version: minimum.to_string(),
            authentication: "not checked while `disable_ai = true`".to_string(),
            production_ready: false,
            messages: vec![format!("Red will not launch {}.", backend.name())],
        };
    }

    let executable = crate::utils::find_executable(&command);
    let installed_version = executable.as_ref().and_then(|executable| {
        std::process::Command::new(executable)
            .arg("--version")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    });
    let version_ready = installed_version
        .as_deref()
        .is_some_and(|version| match backend {
            BackendKind::Claude => launch::supported(version),
            BackendKind::Omp => omp_launch::supported(version),
            BackendKind::Codex => version
                .split_whitespace()
                .last()
                .and_then(|s| semver::Version::parse(s).ok())
                .is_some_and(|v| v >= semver::Version::parse(minimum).unwrap()),
        });
    let missing_host = backend == BackendKind::Codex
        && executable
            .as_deref()
            .zip(installed_version.as_deref())
            .is_some_and(|(exe, description)| {
                missing_code_mode_host(
                    exe,
                    description.split_whitespace().last().unwrap_or_default(),
                    &config.agent.args,
                )
            });
    let production_ready = executable.is_some() && version_ready && !missing_host;
    let mut messages = Vec::new();
    if executable.is_none() {
        messages.push(format!(
            "{} was not found. Check the executable path and sign in with the CLI.",
            backend.name()
        ));
    } else if missing_host {
        messages.push(MISSING_HOST.into());
    } else if !version_ready {
        messages.push(format!(
            "{} {minimum} or newer is required for the Red tool contract.",
            backend.name()
        ));
    } else {
        messages.push(
            "The check is offline; authentication is verified when the first session starts."
                .to_string(),
        );
    }
    if matches!(backend, BackendKind::Claude | BackendKind::Omp) {
        messages.push(if crate::utils::find_executable(codex).is_some(){
            "Inline assist and commit messages use a separate Codex CLI. Check it with -c agent.backend=codex.".into()
        }else{
            "Inline assist and commit messages require Codex. Install it and run `codex login` to enable them.".into()
        });
    }
    AgentCheckReport {
        backend,
        enabled: true,
        command,
        executable,
        installed_version,
        minimum_version: minimum.to_string(),
        authentication: authentication.to_string(),
        production_ready,
        messages,
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;
    #[test]
    fn checks_native_packages_but_leaves_wrappers_to_the_launcher() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("codex");
        std::fs::write(&exe, b"#!/bin/sh").unwrap();
        assert!(!missing_code_mode_host(&exe, "0.175.0", &[] as &[String]));
        std::fs::write(&exe, b"\x7fELF").unwrap();
        assert!(!missing_code_mode_host(&exe, "0.144.1", &[] as &[String]));
        assert!(missing_code_mode_host(&exe, "0.175.0", &[] as &[String]));
        assert!(!missing_code_mode_host(
            &exe,
            "0.175.0",
            &["--code-mode-host", "http://localhost:9000"]
        ));
        assert!(!missing_code_mode_host(
            &exe,
            "0.175.0",
            &["--code-mode-host=http://localhost:9000"]
        ));
        std::fs::write(
            root.path().join(format!(
                "codex-code-mode-host{}",
                std::env::consts::EXE_SUFFIX
            )),
            b"host",
        )
        .unwrap();
        assert!(!missing_code_mode_host(&exe, "0.175.0", &[] as &[String]));
    }
}
