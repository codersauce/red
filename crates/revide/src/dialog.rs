//! One settings draft shared by the native window and the in-editor fallback.
mod chooser;
mod chrome;
mod controls;
mod general;
mod labels;
mod preview;
mod problem;
mod window;
pub use chooser::Chooser;
pub use problem::{Problem, Recovery};
pub use window::SettingsWindow;
#[cfg(target_os = "macos")]
pub use window::{viewport_id, TITLE};

use crate::{
    grid,
    settings::{Settings, Source},
};
use eframe::egui::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Page {
    General,
    Appearance,
    Motion,
    Keyboard,
    Configuration,
}
impl Page {
    const ALL: [Self; 5] = [
        Self::General,
        Self::Appearance,
        Self::Motion,
        Self::Keyboard,
        Self::Configuration,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Motion => "Cursor & Motion",
            Self::Keyboard => "Keyboard",
            Self::Configuration => "Configuration",
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    page: Color32,
    rail: Color32,
    card: Color32,
    sel: Color32,
    ink: Color32,
    title: Color32,
    sub: Color32,
    line: Color32,
    btn: Color32,
    well: Color32,
    accent: Color32,
    track: Color32,
    dark: bool,
}
fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
impl Palette {
    fn new(dark: bool) -> Self {
        let pair = |l, d| rgb(if dark { d } else { l });
        Self {
            page: pair(0xf3f0e9, 0x252529),
            rail: pair(0xf9f6ee, 0x2c2c30),
            card: pair(0xece9e2, 0x303035),
            sel: pair(0xece7df, 0x414146),
            ink: pair(0x384454, 0xe7e6e4),
            title: pair(0x282826, 0xf5f4f2),
            sub: pair(0x5e6977, 0xc2c3cf),
            line: pair(0xdedbd5, 0x414148),
            btn: pair(0xe3dfd8, 0x424248),
            well: pair(0xfbf9f7, 0x1c1c21),
            accent: pair(0xce2c42, 0xff6473),
            track: pair(0xcecac4, 0x56575d),
            dark,
        }
    }
    fn apply(self, ui: &mut Ui) {
        let style = ui.style_mut();
        style.spacing.item_spacing = vec2(6., 0.);
        style.spacing.button_padding = vec2(10., 5.);
        style.spacing.interact_size.y = 24.;
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(13.));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(13.));
        style.visuals = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        let v = &mut style.visuals;
        v.override_text_color = Some(self.ink);
        v.window_fill = self.page;
        v.extreme_bg_color = self.well;
        v.selection.bg_fill = self.accent.gamma_multiply(0.26);
        v.selection.stroke = Stroke::new(1.0_f32, self.accent);
        for (state, bg) in [
            (&mut v.widgets.inactive, self.btn),
            (&mut v.widgets.hovered, self.sel),
            (&mut v.widgets.active, self.track),
        ] {
            state.weak_bg_fill = bg;
            state.corner_radius = 10.into();
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0_f32, self.ink);
        }
    }
}
fn strong(ui: &Ui, size: f32) -> FontId {
    let family = FontFamily::Name(grid::STRONG.into());
    if ui.fonts(|f| f.lock().fonts.definitions().families.contains_key(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

#[derive(Default, PartialEq, Clone, Copy)]
pub enum Command {
    #[default]
    None,
    Open,
    Embedded,
    Close,
    Save,
    Discard,
    Revert,
}

pub(crate) fn icon(ctx: &Context) -> TextureHandle {
    let img =
        eframe::icon_data::from_png_bytes(include_bytes!("../../../images/revide/revide-64.png"))
            .expect("bundled Revide icon");
    ctx.load_texture(
        "revide-mark",
        ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba),
        TextureOptions::LINEAR,
    )
}

pub struct Dialog {
    page: Page,
    history: Vec<Page>,
    index: usize,
    palette: Palette,
    base: Settings,
    draft: Settings,
    locks: BTreeMap<String, String>,
    query: String,
    find: Option<&'static str>,
    fonts: Vec<String>,
    advanced: bool,
    preview: preview::Preview,
    general: general::General,
    reduced: bool,
    icon: TextureHandle,
    embedded: bool,
    confirm: bool,
    error: Option<String>,
    stale: bool,
    preview_font: Option<(Option<String>, u16)>,
}
impl Dialog {
    fn open(ctx: &Context, source: &Source, dark: bool, page: Page) -> anyhow::Result<Self> {
        let (base, locks) = source.editable()?;
        let icon = icon(ctx);
        Ok(Self {
            page,
            history: vec![page],
            index: 0,
            palette: Palette::new(dark),
            draft: base.clone(),
            base,
            locks,
            query: String::new(),
            find: None,
            fonts: grid::installed_fonts(),
            advanced: false,
            preview: Default::default(),
            general: Default::default(),
            reduced: crate::settings::reduced_motion(),
            icon,
            embedded: false,
            confirm: false,
            error: None,
            stale: false,
            preview_font: None,
        })
    }
    fn dirty(&self) -> bool {
        self.base != self.draft
    }
    fn navigate(&mut self, page: Page, key: Option<&'static str>) {
        if self.page != page {
            self.history.truncate(self.index + 1);
            self.history.push(page);
            self.index += 1;
        }
        self.page = page;
        self.query.clear();
        self.find = key;
    }
    fn refresh(&mut self, source: &Source) {
        match source.editable() {
            Ok((base, locks)) => {
                self.draft = base.clone();
                self.base = base;
                self.locks = locks;
                self.error = None;
                self.stale = false;
                self.confirm = false;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
    pub fn external_change(&mut self, source: &Source, fonts_changed: bool) {
        if fonts_changed {
            self.preview_font = None;
        }
        if self.dirty() {
            match source.editable() {
                Ok((base, locks)) => {
                    self.stale = base != self.base || locks != self.locks;
                    self.locks = locks;
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
        } else {
            self.refresh(source);
        }
    }
    pub fn show(
        &mut self,
        ctx: &Context,
        source: &Source,
        active: &Settings,
        mut cmd: Command,
        fonts_changed: bool,
    ) -> bool {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            cmd = Command::Save;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W)) {
            cmd = Command::Close;
        }
        let p = self.palette;
        if self.embedded {
            let size = (ctx.screen_rect().size() - vec2(16., 16.)).min(vec2(752., 604.));
            let response = Modal::new(Id::new("revide-settings"))
                .frame(Frame::NONE.fill(p.page).corner_radius(16))
                .show(ctx, |ui| {
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    self.contents(ui, rect, source, &mut cmd);
                });
            if response.should_close() {
                cmd = Command::Close;
            }
        } else {
            let popup = Popup::is_any_open(ctx);
            CentralPanel::default()
                .frame(Frame::NONE.fill(p.page))
                .show(ctx, |ui| {
                    self.contents(ui, ui.max_rect(), source, &mut cmd);
                });
            if !popup && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                cmd = Command::Close;
            }
        }
        let mut close = false;
        match cmd {
            Command::Close if self.confirm => self.confirm = false,
            Command::Close if self.dirty() => {
                self.confirm = true;
                ctx.request_repaint();
            }
            Command::Close | Command::Discard => close = true,
            Command::Revert => self.refresh(source),
            Command::Save if self.dirty() => match source.save(&self.base, &self.draft) {
                Ok(saved) => {
                    close = self.confirm;
                    self.base = saved.clone();
                    self.draft = saved;
                    self.stale = false;
                    self.error = None;
                    self.confirm = false;
                    // The existing file watcher applies the committed values.
                    ctx.request_repaint();
                }
                Err(e) => {
                    self.confirm = false;
                    self.error = Some(format!("{e:#}"))
                }
            },
            _ => {}
        }
        let choice = (!close
            && (self.draft.font != active.font || self.draft.font_weight != active.font_weight))
            .then(|| (self.draft.font.clone(), self.draft.font_weight));
        if !fonts_changed && choice != self.preview_font {
            grid::preview_fonts(ctx, choice.as_ref().map(|(name, w)| (name.as_deref(), *w)));
            self.preview_font = choice;
        }
        close
    }

    fn contents(&mut self, ui: &mut Ui, rect: Rect, source: &Source, cmd: &mut Command) {
        self.general.accept_folder(&mut self.draft, &self.locks);
        self.palette.apply(ui);
        let mut body = self.chrome(ui, rect);
        // Allocate this child even when clean. Otherwise revealing Save
        // changes every input's ID halfway through a number or drag.
        let mut footer = ui.new_child(UiBuilder::new().id_salt("actions").max_rect(body));
        if self.dirty() || self.error.is_some() || self.stale || self.confirm {
            self.footer(&mut footer, &mut body, cmd);
        }
        let mut pane = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        pane.set_clip_rect(body);
        let margin = if body.width() < 400. { 9. } else { 20. };
        ScrollArea::vertical()
            .id_salt(("desktop-settings", self.page))
            .auto_shrink([false, false])
            .show(&mut pane, |ui| {
                let width = (ui.available_width() - 2. * margin - 8.).min(590.);
                let inset = (ui.available_width() - width) * 0.5 - 4.;
                ui.add_space(11.);
                let mut rect = ui.available_rect_before_wrap();
                rect.min.x += inset;
                rect.max.x = rect.min.x + width;
                ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                    ui.set_width(width);
                    if self.page == Page::Configuration {
                        self.configuration(ui, source);
                    } else {
                        controls::show(ui, self);
                    }
                });
            });
    }

    fn footer(&mut self, ui: &mut Ui, body: &mut Rect, cmd: &mut Command) {
        let p = self.palette;
        let status = self.error.clone().or_else(|| {
            self.stale.then(|| {
                "Settings changed on disk. Revert to reload, or save your edits.".to_owned()
            })
        });
        let height = if status.is_some() { 78. } else { 46. };
        let rect = Rect::from_min_max(pos2(body.left(), body.bottom() - height), body.max);
        body.max.y = rect.top();
        ui.painter()
            .hline(rect.x_range(), rect.top(), Stroke::new(1.0_f32, p.line));
        let mut footer = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(vec2(12., 6.)))
                .layout(Layout::top_down(Align::Min)),
        );
        if let Some(status) = status {
            footer
                .add(Label::new(RichText::new(&status).size(12.).color(p.accent)).truncate())
                .on_hover_text(status);
            footer.add_space(8.);
        }
        footer.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let fg = if p.dark { p.well } else { Color32::WHITE };
            if self.dirty()
                && ui
                    .add(Button::new(RichText::new("Save").color(fg)).fill(p.accent))
                    .clicked()
            {
                *cmd = Command::Save;
            }
            if self.confirm {
                if ui.button("Discard").clicked() {
                    *cmd = Command::Discard;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm = false;
                }
            } else if ui
                .button(if self.dirty() { "Revert" } else { "Reload" })
                .clicked()
            {
                *cmd = Command::Revert;
            }
            if ui.available_width() > 160. {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(if self.confirm {
                        "Save before closing?"
                    } else {
                        "revide.toml"
                    });
                });
            }
        });
    }

    fn configuration(&self, ui: &mut Ui, source: &Source) {
        let p = self.palette;
        let panel = Frame::NONE.fill(p.card).corner_radius(12).inner_margin(12);
        panel.show(ui,|ui|{
            ui.set_width(ui.available_width());
            labels::caption(ui, "Save location", strong(ui,13.),p.ink);
            ui.add_space(6.);
            labels::caption(ui, source.path().display().to_string(),FontId::proportional(12.),p.sub);
            ui.add_space(7.);
            labels::caption(ui,"Save writes only your edits. Values from [revide] in config.toml and launch flags take precedence.", FontId::proportional(13.),p.ink);
        });
        ui.add_space(18.);
        let toml = toml::to_string_pretty(&self.draft).expect("serializable desktop settings");
        ui.horizontal(|ui| {
            labels::caption(ui, "Resolved settings", strong(ui, 13.), p.ink);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Copy TOML").clicked() {
                    ui.ctx().copy_text(toml.clone());
                }
            });
        });
        ui.add_space(7.);
        labels::caption(
            ui,
            "Includes defaults, overrides and unsaved edits.",
            FontId::proportional(12.),
            p.sub,
        );
        ui.add_space(8.);
        panel.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                Label::new(RichText::new(toml).monospace().size(12.))
                    .wrap()
                    .selectable(true),
            );
        });
    }
}

#[cfg(test)]
mod tests;
