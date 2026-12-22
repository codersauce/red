//! Resolve an existing Rust toolchain offline. A project file must not cause
//! rustup to fetch or execute a toolchain during discovery.
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Component {
    pub name: String,
    pub toolchain: String,
    pub home: PathBuf,
    pub path: PathBuf,
    #[serde(skip)]
    rustup: Option<PathBuf>,
    #[serde(skip)]
    directory: PathBuf,
    #[serde(skip)]
    environment: HashMap<String, String>,
}

fn table(path: &Path) -> Option<toml::Value> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 1048576 {
        return None;
    }
    toml::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn channel(directory: &Path, settings: &toml::Value) -> Option<String> {
    for dir in directory.ancestors() {
        if let Some(name) = settings
            .get("overrides")
            .and_then(|m| m.get(dir.to_str()?))
            .and_then(toml::Value::as_str)
        {
            return Some(name.into());
        }
        for file in ["rust-toolchain", "rust-toolchain.toml"] {
            let p = dir.join(file);
            if !p.is_file() {
                continue;
            }
            if let Some(name) = table(&p)
                .as_ref()
                .and_then(|v| v.get("toolchain"))
                .and_then(|v| v.get("channel"))
                .and_then(toml::Value::as_str)
            {
                return Some(name.into());
            }
            // Path-based or malformed toolchains are never install targets.
            return if file == "rust-toolchain" && fs::metadata(&p).ok()?.len() < 128 {
                Some(fs::read_to_string(p).ok()?.trim().to_owned())
            } else {
                None
            };
        }
    }
    settings
        .get("default_toolchain")?
        .as_str()
        .map(String::from)
}

impl Component {
    pub fn resolve(name: &str, dir: &Path, envs: &HashMap<String, String>) -> Option<Self> {
        let setting = |name: &str| envs.get(name).cloned().or_else(|| env::var(name).ok());
        let home = setting("RUSTUP_HOME").map(PathBuf::from).or_else(|| {
            Some(PathBuf::from(setting("HOME").or_else(|| setting("USERPROFILE"))?).join(".rustup"))
        })?;
        let settings = table(&home.join("settings.toml"))?;
        let version = setting("RUSTUP_TOOLCHAIN").or_else(|| channel(dir, &settings))?;
        let first = version.split('-').next()?;
        if version.len() > 128
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !(matches!(first, "stable" | "nightly" | "beta")
                || semver::Version::parse(first).is_ok())
        {
            return None;
        }
        let host = settings
            .get("default_host_triple")
            .and_then(toml::Value::as_str)
            .unwrap_or(crate::grammar::host_target());
        let toolchain = if version.ends_with(host) {
            version
        } else {
            format!("{version}-{host}")
        };
        let root = home.join("toolchains").join(&toolchain);
        let exe = env::consts::EXE_SUFFIX;
        if !root.join(format!("bin/rustc{exe}")).is_file() {
            return None;
        }
        let path = match name {
            "rust-src" => root.join("lib/rustlib/src/rust/library/core/src/lib.rs"),
            "rust-analyzer" => root.join(format!("bin/rust-analyzer{exe}")),
            _ => return None,
        };
        Some(Self {
            name: name.into(),
            toolchain,
            home,
            path,
            rustup: crate::utils::find_executable("rustup"),
            directory: dir.to_path_buf(),
            environment: envs.clone(),
        })
    }

    pub fn present(&self) -> bool {
        if self.name == "rust-analyzer" {
            crate::utils::find_executable(&self.path.to_string_lossy()).is_some()
        } else {
            self.path.is_file()
        }
    }

    pub fn review(&self) -> Result<String> {
        ensure!(self.rustup.is_some(), "rustup is unavailable");
        Ok(format!(
            "rustup component add {} --toolchain {} (external toolchain in {})",
            self.name,
            self.toolchain,
            self.home.display()
        ))
    }

    pub async fn install(&self) -> Result<()> {
        ensure!(
            Self::resolve(&self.name, &self.directory, &self.environment).as_ref() == Some(self),
            "Project toolchain changed. Review again."
        );
        if self.present() {
            return Ok(());
        }
        let output = tokio::time::timeout(
            Duration::from_secs(300),
            tokio::process::Command::new(self.rustup.as_ref().context("Missing rustup")?)
                .args([
                    "component",
                    "add",
                    &self.name,
                    "--toolchain",
                    &self.toolchain,
                ])
                .env("RUSTUP_HOME", &self.home)
                .env("RUSTUP_AUTO_INSTALL", "0")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        ensure!(
            output.status.success() && self.present(),
            "Rustup failed for {}. {}",
            self.name,
            crate::utils::clean(&String::from_utf8_lossy(&output.stderr))
        );
        Ok(())
    }
}
