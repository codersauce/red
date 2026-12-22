//! Foreground-first styles for persistent UI surfaces and structured diffs.

use crate::color::{blend_color, ensure_minimum_contrast, Color};

use super::{
    Style, Theme, ThemeMode, MINIMUM_SELECTION_STATE_CONTRAST, MINIMUM_SELECTION_TEXT_CONTRAST,
};

/// The meaning of a colored marker, message, or control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Success,
    Warning,
    Error,
    Info,
    Hint,
}

impl Tone {
    /// Used when a theme names no color for the tone.
    const fn fallback(self) -> Color {
        match self {
            Self::Success => Color::Rgb {
                r: 75,
                g: 170,
                b: 95,
            },
            Self::Warning => Color::Rgb {
                r: 213,
                g: 164,
                b: 88,
            },
            Self::Error => Color::Rgb {
                r: 242,
                g: 85,
                b: 90,
            },
            Self::Info | Self::Hint => Color::Rgb {
                r: 90,
                g: 160,
                b: 220,
            },
        }
    }
}

impl Theme {
    /// The theme's own color for a tone, without contrast repair.
    pub(crate) fn tone_color(&self, tone: Tone) -> Option<Color> {
        let keys: &[&str] = match tone {
            Tone::Success => &[
                "gitDecoration.addedResourceForeground",
                "editorGutter.addedBackground",
                "testing.iconPassed",
                "terminal.ansiGreen",
            ],
            Tone::Warning => &[
                "editorWarning.foreground",
                "notificationsWarningIcon.foreground",
                "list.warningForeground",
                "terminal.ansiYellow",
            ],
            Tone::Error => &[
                "editorError.foreground",
                "notificationsErrorIcon.foreground",
                "errorForeground",
                "list.errorForeground",
                "terminal.ansiRed",
            ],
            Tone::Info => &[
                "editorInfo.foreground",
                "notificationsInfoIcon.foreground",
                "terminal.ansiBlue",
            ],
            Tone::Hint => &[
                "editorHint.foreground",
                "editorInlayHint.foreground",
                "descriptionForeground",
            ],
        };
        keys.iter()
            .find_map(|key| self.colors.get(*key).copied())
            .or_else(|| match tone {
                Tone::Error => self.error_style.as_ref().and_then(|style| style.fg),
                _ => None,
            })
    }

    /// The theme's color for a tone, or Red's default for it.
    pub(crate) fn tone_color_or_default(&self, tone: Tone) -> Color {
        self.tone_color(tone).unwrap_or(tone.fallback())
    }
}

/// Text roles whose backgrounds always belong to the surrounding surface.
#[derive(Debug, Clone)]
pub(crate) struct SurfacePalette {
    pub surface: Style,
    pub primary: Style,
    pub secondary: Style,
    pub muted: Style,
    pub accent: Style,
    pub success: Style,
    pub warning: Style,
    pub error: Style,
    pub info: Style,
    pub divider: Style,
}

impl SurfacePalette {
    /// Keeps the surface's visual roles legible on a different, opaque background.
    pub fn on_background(&self, background: Color) -> Self {
        let mut palette = self.clone();
        for style in [
            &mut palette.surface,
            &mut palette.primary,
            &mut palette.secondary,
            &mut palette.accent,
            &mut palette.success,
            &mut palette.warning,
            &mut palette.error,
            &mut palette.info,
        ] {
            style.bg = Some(background);
            style.fg = style.fg.map(|foreground| {
                ensure_minimum_contrast(foreground, background, MINIMUM_SELECTION_TEXT_CONTRAST)
            });
        }
        for style in [&mut palette.muted, &mut palette.divider] {
            style.bg = Some(background);
            style.fg = style.fg.map(|foreground| {
                ensure_minimum_contrast(foreground, background, MINIMUM_SELECTION_STATE_CONTRAST)
            });
        }
        palette
    }

    pub fn new(theme: &Theme, surface: &Style) -> Self {
        let background = blend_color(
            surface.bg.or(theme.style.bg).unwrap_or_default(),
            Color::default(),
        );
        let primary = surface.fg.or(theme.style.fg).unwrap_or(Color::Rgb {
            r: 255,
            g: 255,
            b: 255,
        });
        let color = |keys: &[&str], fallback: Color| {
            keys.iter()
                .find_map(|key| theme.colors.get(*key).copied())
                .unwrap_or(fallback)
        };
        let secondary = color(&["descriptionForeground"], primary);
        let muted = color(
            &["editorLineNumber.foreground", "descriptionForeground"],
            theme.ui_style.muted.fg.unwrap_or(secondary),
        );
        let accent = color(
            &[
                "textLink.foreground",
                "editorInfo.foreground",
                "focusBorder",
            ],
            theme.ui_style.popup_title.fg.unwrap_or(primary),
        );
        let role = |foreground, minimum, bold| Style {
            fg: Some(ensure_minimum_contrast(foreground, background, minimum)),
            bg: Some(background),
            bold,
            italic: false,
            underline: false,
        };
        let tone = |tone| {
            role(
                theme.tone_color_or_default(tone),
                MINIMUM_SELECTION_TEXT_CONTRAST,
                false,
            )
        };
        Self {
            surface: surface.with_bg(Some(background)),
            primary: role(primary, MINIMUM_SELECTION_TEXT_CONTRAST, false),
            secondary: role(secondary, MINIMUM_SELECTION_TEXT_CONTRAST, false),
            muted: role(muted, 3.0, false),
            accent: role(accent, MINIMUM_SELECTION_TEXT_CONTRAST, true),
            success: tone(Tone::Success),
            warning: tone(Tone::Warning),
            error: tone(Tone::Error),
            info: tone(Tone::Info),
            divider: role(muted, 3.0, false),
        }
    }
}

/// Optional overrides for a surface card. Unspecified colors use theme-derived tints.
#[derive(Default)]
pub(crate) struct SurfaceCardColors {
    pub background: Option<Color>,
    pub selected_background: Option<Color>,
    pub border: Option<Color>,
    pub selected_border: Option<Color>,
}

/// A softly tinted card with contrast-safe content, rails, and half-block caps.
pub(crate) struct SurfaceCardPalette {
    pub content: SurfacePalette,
    pub edge: Style,
    pub cap: Style,
}

impl SurfaceCardPalette {
    pub fn new(panel: &SurfacePalette, selected: bool, colors: SurfaceCardColors) -> Self {
        let surface = blend_color(
            panel.surface.bg.unwrap_or_default(),
            Color::Rgb { r: 0, g: 0, b: 0 },
        );
        let light = surface.is_light();
        let neutral = if light {
            Color::Rgb { r: 0, g: 0, b: 0 }
        } else {
            Color::Rgb {
                r: 255,
                g: 255,
                b: 255,
            }
        };
        let background = colors
            .background
            .map(|color| blend_color(color, surface))
            .unwrap_or_else(|| blend_color(tint(neutral, if light { 12 } else { 17 }), surface));
        let accent = panel.accent.fg.unwrap_or(neutral);
        let background = if selected {
            colors
                .selected_background
                .map(|color| blend_color(color, surface))
                .unwrap_or_else(|| {
                    blend_color(tint(accent, if light { 22 } else { 32 }), background)
                })
        } else {
            background
        };
        let edge_color = if selected {
            colors.selected_border.unwrap_or(accent)
        } else {
            colors.border.or(panel.muted.fg).unwrap_or(accent)
        };
        let edge = Style {
            fg: Some(ensure_minimum_contrast(
                edge_color,
                background,
                MINIMUM_SELECTION_TEXT_CONTRAST,
            )),
            bg: Some(background),
            bold: selected,
            ..Style::default()
        };
        let mut content = panel.on_background(background);
        content.accent = edge.clone();
        Self {
            content,
            edge: Style {
                bg: panel.surface.bg,
                bold: false,
                ..edge
            },
            cap: Style {
                fg: Some(background),
                bg: panel.surface.bg,
                ..Style::default()
            },
        }
    }
}

/// Resolved, opaque diff colors. Text colors never carry another surface's background.
pub(crate) struct DiffPalette {
    pub added: Style,
    pub removed: Style,
    pub added_text: Color,
    pub removed_text: Color,
    pub added_marker: Color,
    pub removed_marker: Color,
    pub hunk: Style,
}

impl DiffPalette {
    pub fn new(theme: &Theme) -> Self {
        let surface = SurfacePalette::new(theme, &theme.style);
        let background = surface.surface.bg.unwrap_or_default();
        let accent = |added: bool| {
            let (keys, scope, fallback) = if added {
                (
                    [
                        "gitDecoration.addedResourceForeground",
                        "editorGutter.addedBackground",
                        "terminal.ansiGreen",
                    ],
                    "markup.inserted.diff",
                    Color::Rgb {
                        r: 80,
                        g: 160,
                        b: 100,
                    },
                )
            } else {
                (
                    [
                        "gitDecoration.deletedResourceForeground",
                        "editorGutter.deletedBackground",
                        "terminal.ansiRed",
                    ],
                    "markup.deleted.diff",
                    Color::Rgb {
                        r: 210,
                        g: 85,
                        b: 95,
                    },
                )
            };
            keys[..2]
                .iter()
                .find_map(|key| theme.colors.get(*key).copied())
                .or_else(|| theme.get_style(scope).and_then(|style| style.fg))
                .or_else(|| theme.colors.get(keys[2]).copied())
                .unwrap_or(fallback)
        };
        let added = accent(true);
        let removed = accent(false);
        let resolve = |line_key: &str, text_key: &str, accent: Color| {
            let line = theme
                .colors
                .get(line_key)
                .copied()
                .or_else(|| theme.colors.get(text_key).copied())
                .unwrap_or_else(|| tint(accent, 32));
            let line = blend_color(line, background);
            let text = theme
                .colors
                .get(text_key)
                .copied()
                .unwrap_or_else(|| tint(accent, 72));
            // Keep inline emphasis subordinate to the code and its line tint,
            // even when a theme supplies a very strong text background.
            let text = blend_color(tint(blend_color(text, line), 160), line);
            (theme.style.with_bg(Some(line)), text)
        };
        let (added_style, added_text) = resolve(
            "diffEditor.insertedLineBackground",
            "diffEditor.insertedTextBackground",
            added,
        );
        let (removed_style, removed_text) = resolve(
            "diffEditor.removedLineBackground",
            "diffEditor.removedTextBackground",
            removed,
        );
        let hunk_background = theme
            .colors
            .get("multiDiffEditor.headerBackground")
            .copied()
            .or_else(|| {
                theme
                    .line_highlight_style
                    .as_ref()
                    .and_then(|style| style.bg)
            })
            .unwrap_or_else(|| {
                tint(
                    surface.accent.fg.unwrap_or(added),
                    if theme.mode() == ThemeMode::Light {
                        20
                    } else {
                        28
                    },
                )
            });
        Self {
            added: added_style,
            removed: removed_style,
            added_text,
            removed_text,
            added_marker: ensure_minimum_contrast(added, background, 3.0),
            removed_marker: ensure_minimum_contrast(removed, background, 3.0),
            hunk: surface
                .secondary
                .with_bg(Some(blend_color(hunk_background, background))),
        }
    }
}

fn tint(color: Color, alpha: u8) -> Color {
    let (Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. }) = color;
    Color::Rgba { r, g, b, a: alpha }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast_ratio;

    #[test]
    fn tones_stay_distinct_and_legible_in_every_bundled_theme() {
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/themes")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let theme = crate::theme::parse_vscode_theme(path.to_str().unwrap()).unwrap();
            for surface in [&theme.ui_style.dialog, &theme.ui_style.popup] {
                let palette = SurfacePalette::new(&theme, surface);
                let background = palette.surface.bg.unwrap();
                for style in [
                    &palette.success,
                    &palette.warning,
                    &palette.error,
                    &palette.info,
                ] {
                    let contrast = contrast_ratio(style.fg.unwrap(), background);
                    assert!(
                        contrast >= MINIMUM_SELECTION_TEXT_CONTRAST - 0.05,
                        "{path:?}: {contrast}"
                    );
                }
                assert_ne!(palette.error.fg, palette.success.fg, "{path:?}");
            }
        }
    }

    #[test]
    fn tones_fall_back_when_a_theme_names_no_colors() {
        let mut theme = Theme::default();
        theme.colors.clear();
        assert_eq!(theme.tone_color(Tone::Success), None);
        assert_eq!(
            theme.tone_color_or_default(Tone::Success),
            Tone::Success.fallback()
        );
    }

    #[test]
    fn surface_cards_keep_overrides_and_text_contrast() {
        for path in ["themes/kanso.json", "themes/night-owl-light.json"] {
            let theme = crate::theme::parse_vscode_theme(path).unwrap();
            let panel = SurfacePalette::new(&theme, &theme.ui_style.dialog);
            let override_color = Color::Rgba {
                r: 90,
                g: 110,
                b: 130,
                a: 80,
            };
            for selected in [false, true] {
                let card = SurfaceCardPalette::new(
                    &panel,
                    selected,
                    SurfaceCardColors {
                        background: Some(override_color),
                        selected_background: Some(override_color),
                        ..SurfaceCardColors::default()
                    },
                );
                let background = blend_color(override_color, panel.surface.bg.unwrap());
                assert_eq!(card.content.surface.bg, Some(background));
                assert_eq!(card.cap.fg, Some(background));
                assert_eq!(card.cap.bg, panel.surface.bg);
                assert_eq!(card.edge.bg, panel.surface.bg);
                for style in [
                    &card.content.primary,
                    &card.content.secondary,
                    &card.content.accent,
                ] {
                    assert_eq!(style.bg, Some(background));
                    assert!(
                        contrast_ratio(style.fg.unwrap(), background) >= 4.5,
                        "{path}"
                    );
                }
            }
        }
    }

    #[test]
    fn one_dark_has_distinct_opaque_diff_surfaces() {
        let theme = crate::theme::parse_vscode_theme("themes/one-dark-pro.json").unwrap();
        let palette = DiffPalette::new(&theme);
        assert_ne!(palette.added.bg, theme.style.bg);
        assert_ne!(palette.removed.bg, theme.style.bg);
        assert_ne!(palette.added.bg, palette.removed.bg);
        assert!(matches!(palette.added.bg, Some(Color::Rgb { .. })));
        assert!(matches!(palette.removed.bg, Some(Color::Rgb { .. })));
    }

    #[test]
    fn all_bundled_themes_have_resolved_diff_backgrounds() {
        for entry in std::fs::read_dir("themes").unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let theme = crate::theme::parse_vscode_theme(path.to_str().unwrap()).unwrap();
            let palette = DiffPalette::new(&theme);
            for color in [palette.added.bg, palette.removed.bg, palette.hunk.bg] {
                assert!(
                    matches!(color, Some(Color::Rgb { .. })),
                    "{}",
                    path.display()
                );
            }
        }
    }
}
