//! Red reads config.toml and -c once. Only this frontend interprets its
//! `[revide]` table. The optional sidecar also works alongside older Red builds.
mod edit;

use crate::effects::{CursorSettings, Effect};
use anyhow::{ensure, Context};
use red::config::{Config, ConfigRecovery, LoadedConfig};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Starting folder for native file dialogs and relative launcher paths.
    pub default_directory: String,
    pub remember_workspaces: bool,
    pub updates: crate::updates::Mode,
    pub font: Option<String>,
    pub font_weight: u16,
    pub font_size: f32,
    pub padding: f32,
    pub motion: bool,
    /// Draw box characters, blocks and Powerline separators on the pixel grid.
    pub box_drawing: bool,
    /// Map printable Option combinations to Red Alt shortcuts on macOS.
    pub option_as_alt: bool,
    pub cursor: CursorSettings,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            default_directory: "~".into(),
            remember_workspaces: true,
            updates: Default::default(),
            font: None,
            font_weight: fontdb::Weight::NORMAL.0,
            font_size: 16.,
            padding: 6.,
            motion: true,
            box_drawing: true,
            option_as_alt: true,
            cursor: CursorSettings::default(),
        }
    }
}

#[derive(Clone, Default, clap::Args)]
pub struct Overrides {
    #[arg(long)]
    pub font: Option<String>,
    /// Preferred font weight (1–1000, e.g. 400 for regular or 500 for medium).
    #[arg(long)]
    pub font_weight: Option<u16>,
    #[arg(long)]
    pub font_size: Option<f32>,
    /// Disable scroll, cursor motion, particles and blinking.
    #[arg(long)]
    pub no_motion: bool,
    /// Comma-separated effects, or none for the plain stretch animation.
    #[arg(long, value_enum, value_delimiter = ',')]
    pub cursor_effect: Vec<Effect>,
    /// Red editor configuration overrides, including revide.cursor.*.
    #[arg(short = 'c', long = "config")]
    pub config: Vec<String>,
}

type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = path.metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[derive(Clone)]
pub struct Source {
    args: Overrides,
    paths: [PathBuf; 2],
    seen: [Stamp; 2],
}

impl Source {
    pub fn new(args: Overrides) -> Self {
        let paths = [Config::path("config.toml"), Config::path("revide.toml")];
        let seen = paths.each_ref().map(|p| stamp(p));
        Self { args, paths, seen }
    }
    pub fn load(&self) -> anyhow::Result<LoadedConfig> {
        Config::load_user_file(&self.paths[0], &self.args.config)
    }
    pub fn settings(&self, loaded: &LoadedConfig) -> anyhow::Result<Settings> {
        let text = match fs::read_to_string(self.path()) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(e).with_context(|| format!("Cannot read {}", self.path().display()))
            }
        };
        self.resolve(loaded, &text)
    }

    pub fn path(&self) -> &Path {
        &self.paths[1]
    }

    fn resolve(&self, loaded: &LoadedConfig, text: &str) -> anyhow::Result<Settings> {
        let defaults = toml::from_str(text)
            .with_context(|| format!("Invalid TOML in {}", self.path().display()))?;
        let mut s: Settings = loaded
            .config
            .revide_settings(defaults)
            .try_into()
            .context("Invalid Revide setting")?;
        if let Some(font) = &self.args.font {
            s.font = Some(font.clone());
        }
        if let Some(weight) = self.args.font_weight {
            s.font_weight = weight;
        }
        if let Some(size) = self.args.font_size {
            s.font_size = size;
        }
        if !self.args.cursor_effect.is_empty() {
            s.cursor.vfx_mode.clone_from(&self.args.cursor_effect);
        }
        s.motion &= !self.args.no_motion;
        ensure!(
            (1..=1000).contains(&s.font_weight),
            "font_weight must be between 1 and 1000"
        );
        ensure!(
            (8.0..=64.0).contains(&s.font_size),
            "font_size must be between 8 and 64"
        );
        ensure!(
            (0.0..=48.0).contains(&s.padding),
            "padding must be between 0 and 48"
        );
        s.cursor.validate()?;
        Ok(s)
    }

    /// Follow symlinks and atomic replacements without waking the renderer.
    /// Never hot-apply unrelated editor, trust or plugin configuration.
    pub fn reload(&mut self) -> Option<anyhow::Result<Settings>> {
        let seen = self.paths.each_ref().map(|p| stamp(p));
        if self.seen == seen {
            return None;
        }
        self.seen = seen;
        Some(
            self.checked_load()
                .and_then(|loaded| self.settings(&loaded)),
        )
    }

    fn checked_load(&self) -> anyhow::Result<LoadedConfig> {
        let loaded = self.load()?;
        ensure!(
            loaded.recovery != ConfigRecovery::WholeFileFallback
                && !loaded
                    .diagnostics
                    .iter()
                    .any(|d| d.path == "revide" || d.path.starts_with("revide.")),
            "Invalid Revide settings in {}",
            self.paths[0].display()
        );
        Ok(loaded)
    }
}

/// Read system preferences before the UI loop. An explicit motion opt-out always wins.
#[cfg(target_os = "macos")]
pub fn reduced_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(windows)]
pub fn reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    let mut enabled = 1_i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a single Win32 BOOL.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        )
    };
    ok != 0 && enabled == 0
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn reduced_motion() -> bool {
    // GNOME stores this in dconf. Other desktops may use motion=false.
    std::process::Command::new("/usr/bin/gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"false")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::Path;

    pub(crate) fn source(root: &Path, args: Overrides) -> Source {
        Source {
            args,
            paths: [root.join("config.toml"), root.join("revide.toml")],
            seen: [None, None],
        }
    }

    #[test]
    fn weight_defaults_to_regular_and_follows_the_font_config_layers() {
        use clap::Parser;
        let dir = tempfile::tempdir().unwrap();
        let mut src = source(dir.path(), Overrides::default());
        assert_eq!(src.settings(&src.load().unwrap()).unwrap().font_weight, 400);
        fs::write(&src.paths[1], "font_weight=500").unwrap();
        assert_eq!(src.reload().unwrap().unwrap().font_weight, 500);
        fs::write(&src.paths[0], "[revide]\nfont_weight=600").unwrap();
        assert_eq!(src.reload().unwrap().unwrap().font_weight, 600);
        let cli = crate::Options::try_parse_from([
            "revide",
            "-c",
            "revide.font_weight=700",
            "--font-weight",
            "500",
            "--font-size",
            "21.5",
        ])
        .unwrap();
        src.args = cli.desktop;
        let loaded = src.load().unwrap();
        let settings = src.settings(&loaded).unwrap();
        assert_eq!((settings.font_weight, settings.font_size), (500, 21.5));
        src.args.font_weight = None;
        assert_eq!(src.settings(&loaded).unwrap().font_weight, 700);
    }

    #[test]
    fn box_drawing_defaults_on_and_live_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let mut src = source(dir.path(), Overrides::default());
        assert!(src.settings(&src.load().unwrap()).unwrap().box_drawing);
        fs::write(&src.paths[1], "box_drawing=false").unwrap();
        assert!(!src.reload().unwrap().unwrap().box_drawing);
        fs::write(&src.paths[0], "[revide]\nbox_drawing=true").unwrap();
        assert!(src.reload().unwrap().unwrap().box_drawing);
        src.args.config.push("revide.box_drawing=false".into());
        assert!(!src.settings(&src.load().unwrap()).unwrap().box_drawing);
    }

    #[test]
    fn desktop_layers_merge_without_changing_terminal_cursor_settings() {
        let dir = tempfile::tempdir().unwrap();
        let src = source(
            dir.path(),
            Overrides {
                config: vec![r#"revide.cursor.vfx_mode=["railgun", "wireframe"]"#.into()],
                font_size: Some(19.),
                ..Default::default()
            },
        );
        fs::write(
            &src.paths[0],
            r#"
            [cursor]
            insert="steady_underscore"
            [revide]
            font_size = 15
            option_as_alt = false
            [revide.cursor]
            vfx_mode = "torpedo"
            trail_size = 0.6
        "#,
        )
        .unwrap();
        fs::write(
            &src.paths[1],
            r#"
            font="Test"
            [cursor]
            trail_size=0.2
            animation_length=0.25
        "#,
        )
        .unwrap();
        let loaded = src.load().unwrap();
        assert!(loaded.is_clean(), "{:?}", loaded.diagnostics);
        assert_eq!(
            loaded.config.cursor.insert,
            red::config::CursorShape::SteadyUnderscore
        );
        let settings = src.settings(&loaded).unwrap();
        assert_eq!(settings.font_size, 19.);
        assert_eq!(settings.font.as_deref(), Some("Test"));
        assert!(!settings.option_as_alt);
        assert_eq!(settings.cursor.trail_size, 0.6);
        assert_eq!(settings.cursor.animation_length, 0.25);
        assert_eq!(
            settings.cursor.vfx_mode,
            [Effect::Railgun, Effect::Wireframe]
        );
    }

    #[test]
    fn reload_recovers_from_invalid_files_and_atomic_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let mut src = source(dir.path(), Overrides::default());
        assert!(src.reload().is_none());
        fs::write(&src.paths[1], "option_as_alt=false").unwrap();
        assert!(!src.reload().unwrap().unwrap().option_as_alt);
        assert!(src.reload().is_none());
        for invalid in [
            "[cursor]\ntrail_size=nan",
            "[cursor]\nvfx_mode='fireworks'",
            "font_weight=0",
            "font_weight=1001",
            "not valid toml",
        ] {
            fs::write(&src.paths[1], invalid).unwrap();
            assert!(src.reload().unwrap().is_err());
            assert!(src.reload().is_none());
        }
        let new = dir.path().join("replacement");
        fs::write(&new, "[cursor]\nvfx_mode='pixiedust'").unwrap();
        fs::rename(new, &src.paths[1]).unwrap();
        let settings = src.reload().unwrap().unwrap();
        assert!(settings.option_as_alt);
        assert_eq!(settings.cursor.vfx_mode, [Effect::PixieDust]);
        fs::write(&src.paths[0], "[revide.cursor]\nvfx_mode=[]").unwrap();
        assert!(src.reload().unwrap().unwrap().cursor.vfx_mode.is_empty());
        fs::write(&src.paths[0], "[revide.cursor").unwrap();
        assert!(src.reload().unwrap().is_err());
    }

    #[test]
    fn explicit_effects_replace_config_and_motion_opt_out_wins() {
        use clap::Parser;
        let opts = crate::Options::try_parse_from([
            "revide",
            "--cursor-effect",
            "pixiedust,ripple",
            "--no-motion",
        ])
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut src = source(dir.path(), opts.desktop);
        fs::write(&src.paths[1], "motion=true\n[cursor]\nvfx_mode='railgun'").unwrap();
        let settings = src.reload().unwrap().unwrap();
        assert_eq!(
            settings.cursor.vfx_mode,
            [Effect::PixieDust, Effect::Ripple]
        );
        assert!(!settings.motion);
    }
}
