//! Keep a failed launch separate from a settings warning in a live editor.
use super::{
    controls::chevron,
    icon,
    labels::{caption, Labels},
    strong, Palette,
};
use crate::launcher;
use eframe::egui::*;
use red::cli::Args;
use std::{path::Path, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    Retry,
    Close,
}

pub struct Problem {
    mark: TextureHandle,
    title: &'static str,
    summary: String,
    details: String,
    expanded: bool,
    copied_until: f64,
}

impl Problem {
    fn new(
        ctx: &Context,
        title: &'static str,
        summary: impl Into<String>,
        details: String,
    ) -> Self {
        Self {
            mark: icon(ctx),
            title,
            summary: summary.into(),
            details,
            expanded: false,
            copied_until: 0.,
        }
    }

    pub fn configuration(ctx: &Context, error: &anyhow::Error) -> Self {
        Self::new(
            ctx,
            "Couldn’t load the configuration",
            "Check your Red configuration and launch options, then try again.",
            format!("{error:#}"),
        )
    }

    pub fn settings(ctx: &Context, error: &anyhow::Error) -> Self {
        let reason = error
            .downcast_ref::<toml::de::Error>()
            .map(|e| e.message().to_owned())
            .unwrap_or_else(|| error.root_cause().to_string());
        // A deserializer can list dozens of valid keys. Keep the full list in Details.
        let summary = reason
            .split(", expected one of")
            .next()
            .unwrap_or(&reason)
            .lines()
            .next()
            .unwrap_or("Check your Revide settings.");
        let summary = if let Some(key) = summary
            .strip_prefix("unknown field `")
            .and_then(|s| s.split('`').next())
        {
            format!("Unknown setting “{key}”.")
        } else {
            summary.to_owned()
        };
        Self::new(
            ctx,
            "Couldn’t apply settings",
            summary,
            format!("{error:#}"),
        )
    }

    pub fn editor(ctx: &Context, details: String, args: Option<&Args>) -> Self {
        let Some(args) = args else {
            return Self::new(ctx,"Revide couldn’t continue",
                "Close this window and reopen Revide. If the problem continues, include the details below when reporting it.",details);
        };
        if args.resume {
            return Self::new(
                ctx,
                "Couldn’t restore the session",
                "Check that the saved workspace is still available, then try again.",
                details,
            );
        }
        if let Some(root) = args.root.as_deref().filter(|s| !Path::new(s).is_dir()) {
            let dir = launcher::display(Path::new(root));
            return Self::new(
                ctx,
                "Workspace unavailable",
                format!("Check that “{dir}” exists and you have access to it."),
                details,
            );
        }
        if let Some(file) = args.files.first() {
            let name = Path::new(file)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            return Self::new(
                ctx,
                "Couldn’t open the file",
                format!("Check that “{name}” is readable, then try again."),
                details,
            );
        }
        Self::new(
            ctx,
            "Couldn’t start the editor",
            "Review the details below, fix the problem and try again.",
            details,
        )
    }

    /// A retry is possible only before an editor and its buffers have been created.
    pub fn screen(&mut self, ctx: &Context, retry: bool) -> Option<Recovery> {
        let p = Palette::new(ctx.input(|i| i.raw.system_theme == Some(Theme::Dark)));
        CentralPanel::default()
            .frame(Frame::NONE.fill(p.page))
            .show(ctx, |_| {});
        let mut action = None;
        self.surface(ctx, p, true, |ui| {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 32.),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if retry {
                        let fg = if p.dark { p.page } else { Color32::WHITE };
                        let button =
                            Button::new(RichText::new("Try Again").color(fg)).fill(p.accent);
                        if ui.add_sized([98., 32.], button).clicked() {
                            action = Some(Recovery::Retry);
                        }
                    }
                    if ui.add_sized([82., 32.], Button::new("Close")).clicked() {
                        action = Some(Recovery::Close);
                    }
                },
            );
        });
        if retry && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R)) {
            action = Some(Recovery::Retry);
        }
        action
    }

    pub fn notice(&mut self, ctx: &Context) -> (Rect, bool) {
        let p = Palette::new(ctx.input(|i| i.raw.system_theme == Some(Theme::Dark)));
        let mut close = false;
        let rect = self.surface(ctx, p, false, |ui| {
            ui.horizontal(|ui| {
                let available = ui.available_width() - 80.;
                ui.allocate_ui_with_layout(
                    vec2(available, 26.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        caption(
                            ui,
                            "Save changes to reload.",
                            FontId::proportional(12.),
                            p.sub,
                        );
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.button("Dismiss").clicked();
                });
            });
        });
        (rect, close)
    }

    fn surface(
        &mut self,
        ctx: &Context,
        p: Palette,
        full: bool,
        buttons: impl FnOnce(&mut Ui),
    ) -> Rect {
        let screen = ctx.screen_rect();
        let width = (screen.width() - 32.).min(if full { 488. } else { 398. });
        let compact = screen.height() < 340. || width < 365.;
        let padding = if compact {
            14
        } else if full {
            24
        } else {
            16
        };
        let gap = if full && !compact { 20. } else { 12. };
        let footer_height = if full { 32. } else { 26. };
        let (anchor, offset) = if full {
            (Align2::CENTER_CENTER, Vec2::ZERO)
        } else {
            (Align2::RIGHT_TOP, vec2(-16., 16.))
        };
        Area::new(Id::new(("revide-problem", full)))
            .order(Order::Foreground)
            .anchor(anchor, offset)
            .movable(false)
            .show(ctx, |ui| {
                p.apply(ui);
                ui.set_width(width);
                // An Area starts with its previous content size. Measure from the
                // current viewport so opening details can grow a collapsed card.
                ui.set_max_height(screen.height() - 32.);
                let frame = Frame::popup(ui.style())
                    .shadow(epaint::Shadow {
                        offset: [0, 4],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(if p.dark { 68 } else { 26 }),
                    })
                    .corner_radius(16)
                    .fill(p.rail)
                    .stroke((1., p.line))
                    .inner_margin(padding);
                frame.show(ui, |ui| {
                    // Keep the actions fully visible even at the minimum window size.
                    let body_height =
                        (ui.available_height() - footer_height - gap).clamp(32., 340.);
                    ScrollArea::vertical()
                        .min_scrolled_height(32.)
                        .max_height(body_height)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            self.header(ui, p, full, compact);
                            ui.painter().hline(
                                ui.max_rect().x_range(),
                                ui.cursor().top(),
                                (1., p.line),
                            );
                            ui.add_space(10.);
                            self.diagnostics(ui, p);
                        });
                    ui.add_space(gap);
                    buttons(ui);
                });
            })
            .response
            .rect
    }

    fn header(&self, ui: &mut Ui, p: Palette, full: bool, compact: bool) {
        let (side, size, gap) = match (full, compact) {
            (true, false) => (48., 19., 20.),
            (true, true) => (36., 17., 12.),
            _ => (36., 15., 14.),
        };
        ui.horizontal_top(|ui| {
            let (_, mark) = ui.allocate_space(Vec2::splat(side));
            ui.painter().image(
                self.mark.id(),
                mark,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            ui.add_space(9.);
            ui.vertical(|ui| {
                caption(ui, self.title, strong(ui, size), p.title);
                ui.add_space(5.);
                caption(ui, &self.summary, FontId::proportional(13.), p.ink);
            });
        });
        ui.add_space(gap);
    }

    fn diagnostics(&mut self, ui: &mut Ui, p: Palette) {
        ui.horizontal(|ui| {
            let text = if self.expanded {
                "Hide Details"
            } else {
                "Show Details"
            };
            let toggle = ui
                .allocate_response(vec2(111., 26.), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            toggle.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, text));
            if toggle.clicked() {
                self.expanded = !self.expanded;
                ui.ctx().request_repaint();
            }
            let color = if toggle.hovered() || toggle.has_focus() {
                p.accent
            } else {
                p.ink
            };
            let pos = toggle.rect.left_center();
            let direction = if self.expanded {
                Vec2::DOWN
            } else {
                Vec2::RIGHT
            };
            chevron(ui, pos + vec2(5., 0.), direction, 4., color);
            ui.painter().label_text(
                pos + vec2(18., 0.),
                Align2::LEFT_CENTER,
                text,
                FontId::proportional(13.),
                color,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let now = ui.input(|i| i.time);
                let copied = now < self.copied_until;
                if ui
                    .button(if copied { "Copied" } else { "Copy Details" })
                    .clicked()
                {
                    ui.ctx().copy_text(self.details.clone());
                    self.copied_until = now + 1.6;
                    ui.ctx().request_repaint_after(Duration::from_millis(1650));
                }
            });
        });
        if self.expanded {
            ui.add_space(10.);
            Frame::NONE
                .fill(p.well)
                .corner_radius(8)
                .inner_margin(10)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        Label::new(
                            RichText::new(&self.details)
                                .monospace()
                                .size(12.)
                                .color(p.ink),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_buttons_stay_inside_the_clip_rect_after_resize_and_disclosure() {
        let ctx = Context::default();
        let mut error = Problem::configuration(
            &ctx,
            &anyhow::anyhow!("{}", "a long diagnostic\n".repeat(60)),
        );
        // Window content excludes the 32-point macOS title bar.
        for (size, theme, expanded) in [
            (vec2(752., 572.), Theme::Light, false),
            (vec2(354., 280.), Theme::Light, false),
            (vec2(354., 280.), Theme::Light, true),
            (vec2(320., 200.), Theme::Dark, true),
            (vec2(320., 200.), Theme::Dark, false),
            (vec2(1100., 740.), Theme::Light, true),
        ] {
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            error.expanded = expanded;
            let mut output = FullOutput::default();
            for _ in 0..4 {
                output = ctx.run(
                    RawInput {
                        screen_rect: Some(screen),
                        system_theme: Some(theme),
                        // Advance beyond the popup fade before checking paint colors.
                        predicted_dt: 0.2,
                        ..Default::default()
                    },
                    |ctx| {
                        assert!(error.screen(ctx, true).is_none());
                    },
                );
            }
            let p = Palette::new(theme == Theme::Dark);
            for (label, color, width) in [("Close", p.btn, 82.), ("Try Again", p.accent, 98.)] {
                let (bounds, clip) = output
                    .shapes
                    .iter()
                    .find_map(|shape| {
                        if let Shape::Rect(r) = &shape.shape {
                            if r.fill == color && (r.rect.width() - width).abs() < 0.5 {
                                return Some((r.rect, shape.clip_rect));
                            }
                        }
                        None
                    })
                    .unwrap_or_else(|| panic!("missing {label} at {size:?}, expanded={expanded}"));
                assert!(
                    bounds.height() >= 32.
                        && screen.contains_rect(bounds)
                        && clip.contains_rect(bounds),
                    "{label} clipped at {size:?}: {bounds:?} within {clip:?}, expanded={expanded}"
                );
            }
        }
    }

    #[test]
    fn unknown_key_preserves_the_full_diagnostic_for_copying() {
        let ctx = Context::default();
        let details =
            "unknown field `remember_workspacez`, expected one of `remember_workspaces`, `font`";
        let notice = Problem::settings(&ctx, &anyhow::anyhow!(details));
        assert_eq!(notice.summary, "Unknown setting “remember_workspacez”.");
        assert_eq!(notice.details, details);
        assert!(!notice.expanded);
    }
}
