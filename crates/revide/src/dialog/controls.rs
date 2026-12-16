//! Desktop controls and search share the same keys and labels.
use super::labels::{caption, Labels};
use super::{preview, strong, Dialog, Page, Palette, Settings};
use eframe::egui::*;
use std::ops::RangeInclusive;

struct Field {
    key: &'static str,
    name: &'static str,
    help: &'static str,
    bind: fn(&mut Settings) -> Input<'_>,
}

enum Input<'a> {
    Font(&'a mut Option<String>),
    Weight(&'a mut u16),
    Toggle(&'a mut bool),
    Percent(&'a mut f64, f64),
    Points(&'a mut f32, RangeInclusive<f64>, f64),
    Number(&'a mut f64, RangeInclusive<f64>, f64, &'static str),
}

// Derive the lookup key from the exact struct field edited by the widget.
macro_rules! field {
    ($($key:ident).+, $name:literal, $input:ident $(($($arg:expr),*))? $(, $help:literal)?) => {
        Field {
            key: stringify!($($key).+),
            name: $name,
            help: concat!("" $(, $help)?),
            bind: |s| Input::$input(&mut s.$($key).+ $($(, $arg)*)?),
        }
    };
}

const TEXT: &[Field] = &[
    field!(font, "Font family", Font),
    field!(font_weight, "Weight", Weight),
    field!(font_size, "Size", Points(8.0..=64., 0.5)),
];
const LAYOUT: &[Field] = &[
    field!(padding, "Window padding", Points(0.0..=48., 1.)),
    field!(
        box_drawing,
        "Continuous borders and blocks",
        Toggle,
        "Draw split borders and status line separators without gaps."
    ),
];
const MOVEMENT: &[Field] = &[
    field!(
        motion,
        "Enable motion",
        Toggle,
        "Animate the cursor and scrolling."
    ),
    field!(cursor.trail_size, "Cursor stretch", Percent(1.)),
    field!(
        cursor.animation_length,
        "Travel time",
        Number(0.0..=5000., 10., " ms")
    ),
];
const CURSOR: &[Field] = &[
    field!(
        cursor.short_animation_length,
        "Short moves",
        Number(0.0..=5000., 5., " ms"),
        "Time limit for short horizontal moves."
    ),
    field!(
        cursor.animate_in_insert_mode,
        "Animate in Insert mode",
        Toggle
    ),
    field!(
        cursor.animate_command_line,
        "Animate on the command line",
        Toggle
    ),
    field!(cursor.antialiasing, "Smooth trail edges", Toggle),
    field!(cursor.smooth_blink, "Smooth blinking", Toggle),
    field!(
        cursor.unfocused_outline_width,
        "Unfocused outline",
        Number(0.0..=100., 0.5, "%")
    ),
    field!(
        cursor.cell_color_fallback,
        "Use cell colors as a fallback",
        Toggle,
        "Reverse the cell colors when the theme has no cursor color."
    ),
];
const EFFECTS: &[Field] = &[
    field!(cursor.vfx_opacity, "Opacity", Percent(255.)),
    field!(
        cursor.vfx_particle_lifetime,
        "Particle lifetime",
        Number(0.0..=10000., 10., " ms")
    ),
    field!(
        cursor.vfx_particle_highlight_lifetime,
        "Arrival effect duration",
        Number(0.0..=10000., 10., " ms"),
        "Set to zero to use the particle lifetime."
    ),
    field!(
        cursor.vfx_particle_density,
        "Density",
        Number(0.0..=100., 0.1, ""),
        "Particles per line of travel."
    ),
    field!(
        cursor.vfx_particle_speed,
        "Speed",
        Number(0.0..=1000., 1., " pt/s")
    ),
    field!(
        cursor.vfx_particle_phase,
        "Railgun spiral spacing",
        Number(-100.0..=100., 0.1, "")
    ),
    field!(
        cursor.vfx_particle_curl,
        "Curl",
        Number(-100.0..=100., 0.1, "")
    ),
];
const KEYS: &[Field] = &[
    #[cfg(target_os = "macos")]
    field!(
        option_as_alt,
        "Use Option as Alt",
        Toggle,
        "Send Option shortcuts to Red from either Option key."
    ),
];

pub(super) fn rows() -> impl Iterator<Item = (&'static str, &'static str, Page)> {
    [
        (TEXT, Page::Appearance),
        (LAYOUT, Page::Appearance),
        (MOVEMENT, Page::Motion),
        (CURSOR, Page::Motion),
        (EFFECTS, Page::Motion),
        (KEYS, Page::Keyboard),
    ]
    .into_iter()
    .flat_map(|(fields, page)| fields.iter().map(move |f| (f.key, f.name, page)))
    .chain([
        ("cursor.vfx_mode", "Effects", Page::Motion),
        ("updates", "Software Update", Page::General),
        ("default_directory", "Starting folder", Page::General),
        (
            "remember_workspaces",
            "Remember recent workspaces",
            Page::General,
        ),
    ])
}

pub(super) fn show(ui: &mut Ui, d: &mut Dialog) {
    match d.page {
        Page::General => super::general::show(ui, d),
        Page::Appearance => {
            preview::appearance(ui, d);
            group(ui, d, "Text", TEXT);
            group(ui, d, "Layout", LAYOUT);
        }
        Page::Motion => {
            preview::motion(ui, d);
            group(ui, d, "Movement", MOVEMENT);
            preview::effects(ui, d);
            if d.find
                .is_some_and(|key| CURSOR.iter().chain(EFFECTS).any(|f| f.key == key))
            {
                d.advanced = true;
            }
            ui.add_space(10.);
            let (rect, res) =
                ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::click());
            if res.clicked() {
                d.advanced = !d.advanced;
            }
            res.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::CollapsingHeader,
                    ui.is_enabled(),
                    d.advanced,
                    "Advanced",
                )
            });
            if res.has_focus() || res.hovered() {
                ui.painter().rect_filled(rect, 8, d.palette.sel);
            }
            let origin = rect.left_center() + vec2(16., 0.);
            chevron(
                ui,
                origin,
                if d.advanced { Vec2::Y } else { Vec2::X },
                4.,
                d.palette.ink,
            );
            ui.painter().label_text(
                origin + vec2(13., 0.),
                Align2::LEFT_CENTER,
                "Advanced",
                strong(ui, 13.),
                d.palette.ink,
            );
            if d.advanced {
                group(ui, d, "Cursor", CURSOR);
                group(ui, d, "Effect options", EFFECTS);
            }
        }
        Page::Keyboard => keyboard(ui, d),
        Page::Configuration => {}
    }
}

/// Request a second, deliberately separate click for actions that take
/// effect immediately, outside the editable settings draft.
pub(super) fn confirm_action(
    ui: &Ui,
    p: Palette,
    action: &Response,
    title: &str,
    detail: &str,
    accept: &str,
) -> bool {
    let frame = Frame::popup(ui.style())
        .fill(p.rail)
        .stroke((1., p.line))
        .corner_radius(12)
        .inner_margin(16);
    let response = Popup::from_toggle_button_response(action)
        .align(emath::RectAlign::BOTTOM_END)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .frame(frame)
        .gap(4.)
        .show(|ui| {
            p.apply(ui);
            ui.set_width(268.);
            caption(ui, title, strong(ui, 14.), p.title);
            ui.add_space(6.);
            caption(ui, detail, FontId::proportional(13.), p.sub);
            ui.add_space(16.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let fg = if p.dark { p.page } else { Color32::WHITE };
                let confirm = Button::new(RichText::new(accept).color(fg)).fill(p.accent);
                let accepted = ui.add_sized([94., 28.], confirm).clicked();
                if ui.add_sized([77., 28.], Button::new("Cancel")).clicked() || accepted {
                    ui.close();
                }
                accepted
            })
            .inner
        });
    response.is_some_and(|r| r.inner)
}

pub(super) fn section(
    ui: &mut Ui,
    p: Palette,
    title: &str,
    gap: f32,
    contents: impl FnOnce(&mut Ui),
) {
    ui.add_space(gap);
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), 16.));
    ui.painter().label_text(
        r.left_center() + vec2(10., 0.),
        Align2::LEFT_CENTER,
        title,
        strong(ui, 13.),
        p.ink,
    );
    ui.add_space(9.);
    Frame::new()
        .corner_radius(12)
        .fill(p.card)
        .inner_margin(Margin::symmetric(11, 0))
        .show(ui, contents);
}
pub(super) fn divider(ui: &Ui, rect: Rect, p: Palette) {
    ui.painter()
        .hline(rect.x_range(), rect.top(), Stroke::new(1_f32, p.line));
}
fn group(ui: &mut Ui, d: &mut Dialog, name: &str, fields: &[Field]) {
    let p = d.palette;
    section(
        ui,
        p,
        name,
        if d.page == Page::Keyboard { 4. } else { 22. },
        |ui| {
            for (index, f) in fields.iter().enumerate() {
                let input = (f.bind)(&mut d.draft);
                let lock = d.locks.get(f.key);
                let help =
                    lock.map_or_else(|| f.help.to_owned(), |source| format!("Set by {source}"));
                let width = ui.available_width();
                let control_width = match input {
                    Input::Toggle(_) => 40.,
                    Input::Percent(..) => (width * 0.5).clamp(102., 197.),
                    Input::Font(..) | Input::Weight(..) => (width * 0.56).clamp(95., 215.),
                    _ => 109.,
                };
                let label_width = (width - control_width - 8.).max(30.);
                let title = ui.painter().layout(
                    f.name.into(),
                    FontId::proportional(13.),
                    p.ink,
                    label_width,
                );
                let hint = (!help.is_empty()).then(|| {
                    ui.painter()
                        .layout(help, FontId::proportional(11.), p.sub, label_width)
                });
                let text_height = title.size().y + hint.as_ref().map_or(0., |g| g.size().y + 2.);
                let (_, rect) = ui.allocate_space(vec2(width, (text_height + 14.).max(39.)));
                if index > 0 {
                    divider(ui, rect, p);
                }
                let mut top = rect.left_center() - vec2(0., text_height * 0.5);
                let label = ui.interact(rect, ui.id().with(("label", f.key)), Sense::hover());
                label.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), f.name)
                });
                ui.painter().label_galley(top, title.clone(), p.ink);
                top.y += title.size().y + 2.;
                if let Some(g) = hint {
                    ui.painter().label_galley(top, g, p.sub);
                }
                let region =
                    Align2::RIGHT_CENTER.align_size_within_rect(vec2(control_width, 24.), rect);
                let mut edit = ui.new_child(
                    UiBuilder::new()
                        .id_salt(f.key)
                        .max_rect(region)
                        .layout(Layout::right_to_left(Align::Center)),
                );
                if lock.is_some() {
                    edit.disable();
                }
                let res = match input {
                    Input::Toggle(b) => toggle(&edit, p, rect, b, f.name),
                    Input::Percent(n, max) => slider(&mut edit, p, n, max),
                    Input::Points(n, range, step) => {
                        number(&mut edit, p, n, range, step, " pt", f.name)
                    }
                    Input::Number(n, range, step, suffix) => {
                        number(&mut edit, p, n, range, step, suffix, f.name)
                    }
                    Input::Font(n) => font(&mut edit, p, n, &d.fonts),
                    Input::Weight(n) => weight(&mut edit, p, n),
                }
                .labelled_by(label.id);
                let found = d.find == Some(f.key);
                if found {
                    d.find = None;
                    ui.scroll_to_rect(rect, Some(Align::Center));
                    if res.enabled() {
                        res.request_focus();
                    }
                }
                search_glow(ui, p, label.id, rect, found);
            }
        },
    );
}

pub(super) fn search_glow(ui: &Ui, p: Palette, id: Id, rect: Rect, found: bool) {
    if found {
        let now = ui.input(|i| i.time);
        ui.data_mut(|m| m.insert_temp(id, now));
    }
    if let Some(start) = ui.data(|m| m.get_temp::<f64>(id)) {
        let glow = 1. - ((ui.input(|i| i.time) - start) / 1.6) as f32;
        if glow > 0. {
            ui.painter().rect_stroke(
                rect.expand(2.),
                8,
                Stroke::new(1.6_f32, p.accent.gamma_multiply(glow)),
                StrokeKind::Outside,
            );
            ui.ctx().request_repaint();
        }
    }
}

pub(super) fn toggle(ui: &Ui, p: Palette, rect: Rect, value: &mut bool, name: &str) -> Response {
    let mut res = ui.interact(rect, ui.id().with("toggle"), Sense::click());
    if res.clicked() {
        *value = !*value;
        res.mark_changed();
    }
    res.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *value, name));
    let track = Align2::RIGHT_CENTER.align_size_within_rect(vec2(36., 16.), rect);
    ui.painter()
        .rect_filled(track, 8, if *value { p.accent } else { p.track });
    let a = if *value {
        Align2::RIGHT_CENTER
    } else {
        Align2::LEFT_CENTER
    };
    ui.painter().rect_filled(
        a.align_size_within_rect(vec2(21., 14.), track.shrink(1.)),
        7,
        Color32::WHITE,
    );
    if res.has_focus() {
        ui.painter().rect_stroke(
            track.expand(2.),
            10,
            Stroke::new(1_f32, p.accent),
            StrokeKind::Outside,
        );
    }
    res
}

pub(super) fn chevron(ui: &Ui, at: Pos2, dir: Vec2, length: f32, color: Color32) {
    let side = dir.rot90() * length;
    let tip = dir * length * 0.5;
    ui.painter().add(Shape::line(
        vec![at - tip + side, at + tip, at - tip - side],
        Stroke::new(1.2_f32, color),
    ));
}

fn slider(ui: &mut Ui, p: Palette, value: &mut f64, max: f64) -> Response {
    // Display as a percentage without quantizing manually configured values on paint.
    let mut percent = (*value / max * 100.).round();
    let (_, label) = ui.allocate_space(vec2(42., 20.));
    ui.spacing_mut().slider_width = ui.available_width();
    ui.spacing_mut().slider_rail_height = 4.;
    ui.spacing_mut().interact_size.y = 19.;
    let v = ui.visuals_mut();
    v.selection.bg_fill = p.accent;
    v.widgets.inactive.bg_fill = p.track;
    for state in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
    ] {
        state.corner_radius = 2.into();
        state.expansion = 0.;
        state.fg_stroke = Stroke::NONE;
    }
    let res = ui.add(
        Slider::new(&mut percent, 0.0..=100.)
            .integer()
            .trailing_fill(true)
            .show_value(false),
    );
    if res.changed() {
        *value = if max == 255. {
            (max * percent / 100.).round()
        } else {
            percent / 100.
        };
    }
    ui.painter().label_text(
        label.right_center(),
        Align2::RIGHT_CENTER,
        format!("{percent}%"),
        FontId::proportional(13.),
        p.title,
    );
    let r = res.rect.height() / 2.5;
    let center = pos2(
        lerp(res.rect.x_range().shrink(r), percent as f32 / 100.),
        res.rect.center().y,
    );
    let stroke = if res.has_focus() || res.hovered() {
        p.accent
    } else {
        p.line
    };
    ui.painter()
        .circle(center, r, Color32::WHITE, Stroke::new(1_f32, stroke));
    res
}

fn number<T: emath::Numeric>(
    ui: &mut Ui,
    p: Palette,
    n: &mut T,
    range: RangeInclusive<f64>,
    step: f64,
    suffix: &str,
    name: &str,
) -> Response {
    let scale = match suffix {
        " ms" => 1000.,
        "%" => 100.,
        _ => 1.,
    };
    let mut value = n.to_f64() * scale;
    let (_, buttons) = ui.allocate_space(vec2(19., 24.));
    ui.painter().rect_filled(buttons, 10, p.btn);
    let (up, down) = buttons.split_top_bottom_at_y(buttons.center().y);
    let mut increment = 0.;
    for (label, rect, sign) in [("Increase", up, 1.), ("Decrease", down, -1.)] {
        let res = ui.interact(rect, ui.id().with(label), Sense::click());
        res.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                ui.is_enabled(),
                format!("{label} {name}"),
            )
        });
        if res.clicked() {
            increment = step * sign;
        }
        if res.has_focus() || res.hovered() {
            ui.painter().rect_filled(rect, 6, p.track);
        }
        chevron(ui, rect.center(), vec2(0., -sign as f32), 3., p.title);
    }
    ui.spacing_mut().button_padding = vec2(3., 1.);
    ui.spacing_mut().interact_size.x = 24.;
    ui.style_mut().override_text_style = Some(TextStyle::Body);
    ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    // Leave typed numbers, their caret and selection in the same text
    // engine. At rest match the other Settings labels.
    #[cfg(target_os = "macos")]
    let display_label = !ui.is_enabled() || !ui.memory(|m| m.has_focus(ui.next_auto_id()));
    #[cfg(target_os = "macos")]
    if display_label {
        ui.visuals_mut().override_text_color = Some(Color32::TRANSPARENT);
    }
    let format_number = |v: f64| format!("{}", (v * 1000.).round() / 1000.);
    let mut res = ui.add(
        DragValue::new(&mut value)
            .suffix(suffix)
            .range(range.clone())
            .speed(step)
            .custom_formatter(move |v, _| format_number(v))
            .custom_parser(|s| s.trim().parse::<f64>().ok().filter(|n| n.is_finite())),
    );
    if increment != 0. {
        value = ((value + increment) * 1000.).round() / 1000.;
        res.mark_changed();
    }
    #[cfg(target_os = "macos")]
    if display_label {
        ui.painter().label_text(
            res.rect.center(),
            Align2::CENTER_CENTER,
            format!(
                "{}{suffix}",
                format_number(value.clamp(*range.start(), *range.end()))
            ),
            FontId::proportional(13.),
            p.ink,
        );
    }
    if res.changed() {
        *n = T::from_f64(value.clamp(*range.start(), *range.end()) / scale);
    }
    res
}

fn picker(ui: &mut Ui, p: Palette, label: &str) -> Response {
    let mut job =
        text::LayoutJob::simple_singleline(label.into(), FontId::proportional(13.), p.title);
    job.wrap = text::TextWrapping::truncate_at_width(ui.available_width() - 32.);
    let text = ui.painter().layout_job(job);
    let (rect, res) = ui.allocate_exact_size(vec2(text.size().x + 30., 24.), Sense::click());
    res.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, ui.is_enabled(), label));
    if res.has_focus() || res.hovered() {
        ui.painter()
            .rect_filled(rect.expand2(vec2(3., 1.)), 10, p.sel);
    }
    ui.painter().label_galley(
        rect.left_center() - vec2(0., text.size().y * 0.5),
        text,
        p.title,
    );
    let center = rect.right_center() - vec2(10., 0.);
    ui.painter().circle_filled(center, 10., p.btn);
    for dir in [-Vec2::Y, Vec2::Y] {
        chevron(ui, center + dir * 3., dir, 2.8, p.ink);
    }
    res
}

fn font(ui: &mut Ui, p: Palette, value: &mut Option<String>, fonts: &[String]) -> Response {
    let res = picker(ui, p, value.as_deref().unwrap_or("System default"));
    if ui.is_enabled() {
        Popup::menu(&res)
            .width(208.)
            .style(ui.style().as_ref().clone())
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let id = ui.id().with("font-filter");
                let mut query = ui.data(|m| m.get_temp::<String>(id)).unwrap_or_default();
                if res.clicked() {
                    query.clear();
                }
                let edit = ui.add(
                    TextEdit::singleline(&mut query)
                        .hint_text("Find font")
                        .desired_width(192.),
                );
                if res.clicked() {
                    edit.request_focus();
                }
                let pattern = query.trim().to_lowercase();
                ui.data_mut(|m| m.insert_temp(id, query));
                ui.add_space(4.);
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                ScrollArea::vertical()
                    .id_salt(&pattern)
                    .max_height((ui.ctx().screen_rect().height() * 0.4).min(280.))
                    .show(ui, |ui| {
                        if pattern.is_empty()
                            && ui.selectable_value(value, None, "System default").clicked()
                        {
                            ui.close();
                        }
                        let mut matches = false;
                        for name in fonts
                            .iter()
                            .filter(|name| name.to_lowercase().contains(&pattern))
                        {
                            matches = true;
                            if ui
                                .selectable_label(value.as_ref() == Some(name), name)
                                .clicked()
                            {
                                *value = Some(name.clone());
                                ui.close();
                            }
                        }
                        if !matches && !pattern.is_empty() {
                            ui.label("No matching fonts");
                        }
                    });
            });
    }
    res
}

fn weight(ui: &mut Ui, p: Palette, value: &mut u16) -> Response {
    let weights = [
        (100, "Thin"),
        (200, "Extra light"),
        (300, "Light"),
        (400, "Regular"),
        (500, "Medium"),
        (600, "Semibold"),
        (700, "Bold"),
        (800, "Extra bold"),
        (900, "Black"),
    ];
    let current = value.to_string();
    let label = weights
        .iter()
        .find(|(n, _)| n == value)
        .map_or(current.as_str(), |(_, label)| *label);
    let res = picker(ui, p, label);
    if ui.is_enabled() {
        Popup::menu(&res)
            .width(133.)
            .style(ui.style().as_ref().clone())
            .show(|ui| {
                ScrollArea::vertical()
                    .max_height(ui.ctx().screen_rect().height() * 0.5)
                    .show(ui, |ui| {
                        for (n, label) in weights {
                            ui.selectable_value(value, n, label);
                        }
                    });
            });
    }
    res.on_hover_text("Revide uses the closest installed weight.")
}

fn keyboard(ui: &mut Ui, d: &mut Dialog) {
    let p = d.palette;
    #[cfg(target_os = "macos")]
    {
        group(ui, d, "macOS", KEYS);
        let (a, e) = if d.draft.option_as_alt {
            ("Alt+A · Toggle Agent", "Send Alt+E")
        } else {
            ("Type å", "Start an acute accent")
        };
        shortcuts(ui, p, "Shortcut preview", 22., &[("⌥ A", a), ("⌥ E", e)]);
        ui.add_space(9.);
        Frame::new().inner_margin(Margin::symmetric(10,0)).show(ui,|ui| {
            caption(ui,"Examples use a US keyboard layout. Turn this off to type Option characters and accents.",FontId::proportional(12.),p.sub);
        });
    }
    #[cfg(not(target_os = "macos"))]
    shortcuts(
        ui,
        p,
        "Settings shortcuts",
        4.,
        &[
            ("Ctrl+,", "Open Settings"),
            ("Ctrl+S", "Save changes"),
            ("Esc", "Close Settings"),
        ],
    );
}

fn shortcuts(ui: &mut Ui, p: Palette, name: &str, top: f32, keys: &[(&str, &str)]) {
    section(ui, p, name, top, |ui| {
        for (idx, (key, desc)) in keys.iter().enumerate() {
            let (_, r) = ui.allocate_space(vec2(ui.available_width(), 39.));
            if idx > 0 {
                divider(ui, r, p);
            }
            let mut item = ui.new_child(
                UiBuilder::new()
                    .max_rect(r)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            Frame::new()
                .fill(p.well)
                .corner_radius(5)
                .inner_margin(Margin::symmetric(6, 2))
                .show(&mut item, |ui| {
                    caption(ui, *key, FontId::proportional(12.), p.ink);
                });
            item.with_layout(Layout::right_to_left(Align::Center), |ui| {
                caption(ui, *desc, FontId::proportional(13.), p.ink)
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_covers_each_platform_setting_once() {
        let mut expected = Vec::new();
        let settings = Settings {
            font: Some("Test".into()),
            ..Default::default()
        };
        let table = toml::Table::try_from(settings).unwrap();
        for (key, value) in &table {
            if key == "option_as_alt" && !cfg!(target_os = "macos") {
                continue;
            }
            if let Some(children) = value.as_table() {
                expected.extend(children.keys().map(|child| format!("{key}.{child}")));
            } else {
                expected.push(key.clone());
            }
        }
        let mut actual: Vec<_> = rows().map(|(key, _, _)| key).collect();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn percentages_and_durations_keep_precision_until_edited() {
        let ctx = Context::default();
        let p = Palette::new(false);
        let mut opacity = 145.;
        let mut seconds: f64 = 0.170123456789;
        let mut frame = |events| {
            let mut up = Pos2::ZERO;
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        p.apply(ui);
                        let layout = Layout::right_to_left(Align::Center);
                        ui.allocate_ui_with_layout(vec2(180., 24.), layout, |ui| {
                            slider(ui, p, &mut opacity, 255.);
                        });
                        ui.allocate_ui_with_layout(vec2(108., 24.), layout, |ui| {
                            up = ui.available_rect_before_wrap().right_top() + vec2(-10., 6.);
                            number(ui, p, &mut seconds, 0.0..=5000., 10., " ms", "Travel time");
                        });
                    });
                },
            );
            (up, opacity, seconds)
        };
        let (up, _, _) = frame(vec![]);
        let (_, opacity, seconds) = frame(vec![]);
        assert_eq!(opacity, 145.);
        assert_eq!(seconds, 0.170123456789);
        let click = |pressed| Event::PointerButton {
            pos: up,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(up), click(true)]);
        let (_, _, seconds) = frame(vec![click(false)]);
        assert!((seconds - 0.180123).abs() < 1e-12);
    }
}
