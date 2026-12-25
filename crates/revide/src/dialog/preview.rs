//! Sample text, cursor geometry and particles all go through Revide's painters.
//! The preview owns only a clock and a direction. It never posts editor input.
use super::labels::Labels;
use super::{strong, Dialog, Palette};
use crate::{
    cursor::paint_trail,
    effects::{Body, CursorSettings, Effect, Effects, Jump, Page, CREAM},
    grid::Grid,
};
use eframe::egui::*;
use red::{
    color::Color,
    headless::{LinePatch, StyledSpan},
    theme::Style as TextStyle,
};

pub(super) const EFFECTS: [(Effect, &str, &str); 12] = [
    (
        Effect::Railgun,
        "Railgun",
        "Particles spiral along the path.",
    ),
    (
        Effect::Torpedo,
        "Torpedo",
        "Particles drift back along the path.",
    ),
    (
        Effect::PixieDust,
        "Pixie Dust",
        "Sparkles fall from the path.",
    ),
    (
        Effect::SonicBoom,
        "Sonic Boom",
        "A filled circle expands on arrival.",
    ),
    (Effect::Ripple, "Ripple", "A ring expands on arrival."),
    (
        Effect::Wireframe,
        "Wireframe",
        "An outline expands on arrival.",
    ),
    (
        Effect::Blood,
        "Blood",
        "A crimson drop splats, drips and beats.",
    ),
    (
        Effect::Portal,
        "Portal",
        "Long jumps go in one ring and out another.",
    ),
    (Effect::Tesla, "Tesla", "Lightning strikes the destination."),
    (Effect::Silk, "Silk", "A ribbon swings after the cursor."),
    (Effect::Wake, "Wake", "Letters part along the path."),
    (
        Effect::Shatter,
        "Shatter",
        "Deleted text falls. Undo lifts it back.",
    ),
];

#[derive(Default)]
pub(super) struct Preview {
    started: Option<f64>,
    down: bool,
    pending_g: Option<f64>,
    settings: Option<CursorSettings>,
}

impl Preview {
    fn play(&mut self, now: f64, down: bool) {
        self.pending_g = None;
        self.started = Some(now);
        self.down = down;
    }

    fn key(&mut self, ch: char, now: f64) {
        match ch {
            'G' => self.play(now, true),
            'g' if self.pending_g.is_some_and(|t| now - t < 1.8) => self.play(now, false),
            'g' => self.pending_g = Some(now),
            _ => self.pending_g = None,
        }
    }
}

fn sample(ui: &mut Ui, p: Palette, height: f32, footer: f32) -> (Rect, Rect) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height + footer), Sense::hover());
    ui.painter().rect_filled(rect, 12, p.card);
    let (code, bar) = rect.split_top_bottom_at_y(rect.top() + height);
    let corners = CornerRadius {
        nw: 12,
        ne: 12,
        sw: 0,
        se: 0,
    };
    ui.painter()
        .rect(code, corners, p.well, (1., p.line), StrokeKind::Inside);
    (code, bar.shrink2(vec2(11., 0.)))
}

fn color(c: Color32) -> Color {
    Color::Rgb {
        r: c.r(),
        g: c.g(),
        b: c.b(),
    }
}

/// The short variants keep a meaningful sample visible at large font sizes.
fn snippet(p: Palette, columns: usize, numbered: bool) -> Vec<LinePatch> {
    let [ink, keyword, func, attr, kind, gutter] = if p.dark {
        [0xd8d8de, 0xe5666b, 0x8fa8c8, 0xc2a78c, 0x8fbcb4, 0x92929e]
    } else {
        [0x2b2a30, 0xc0343b, 0x3b5f92, 0x86603c, 0x2c7268, 0x9a949e]
    };
    let token = |s: &str, c: u32, italic| StyledSpan {
        text: s.into(),
        style: TextStyle {
            fg: Some(color(super::rgb(c))),
            italic,
            ..Default::default()
        },
    };
    let plain = |s: &str| token(s, ink, false);
    let attribute = |s: &str| token(s, attr, true);
    let mut lines = vec![
        vec![
            attribute("#"),
            plain("["),
            attribute("cfg"),
            plain("("),
            attribute("unix"),
            plain(")]"),
        ],
        vec![
            token("fn ", keyword, false),
            token("main", func, false),
            plain("() {"),
        ],
        vec![
            token("    println!", kind, false),
            plain("("),
            token(
                if numbered {
                    "\"{MSG}\""
                } else if columns >= 30 {
                    "\"Hello, Revide\""
                } else {
                    "\"Hi\""
                },
                attr,
                false,
            ),
            plain(");"),
        ],
        vec![plain("}")],
    ];
    if numbered {
        let message = if columns >= 38 {
            "\"Welcome to Revide!\""
        } else if columns >= 27 {
            "\"Revide\""
        } else {
            "\"Hi\""
        };
        lines.push(vec![
            token("const ", keyword, false),
            plain("MSG: &"),
            token("str", kind, false),
            plain(" = "),
            token(message, attr, false),
            plain(";"),
        ]);
    } else if columns < 19 {
        lines[2] = vec![plain("    "), token("run", func, false), plain("();")];
    }
    lines
        .into_iter()
        .enumerate()
        .map(|(row, mut spans)| {
            if numbered {
                spans.insert(0, token(&format!("{}  ", row + 1), gutter, false));
            }
            LinePatch {
                row,
                text: spans.iter().map(|s| s.text.as_str()).collect(),
                spans,
            }
        })
        .collect()
}

pub(super) fn appearance(ui: &mut Ui, d: &mut Dialog) {
    let p = d.palette;
    let (area, bar) = sample(ui, p, 144., 30.);
    let mut grid = Grid::preview(ui.ctx(), area, d.draft.font_size);
    let inset = 8. + d.draft.padding;
    let columns = ((area.width() - inset - 5.) / grid.cell.x) as usize;
    let mut lines = snippet(p, columns, false);
    if columns < 12 || 4. * grid.cell.y > area.height() {
        let mut span = lines[0].spans[2].clone();
        span.text = "Aa".into();
        let mut upright = span.clone();
        upright.style.italic = false;
        upright.style.fg = Some(color(p.ink));
        lines = vec![LinePatch {
            row: 0,
            text: "AaAa".into(),
            spans: vec![upright, span],
        }];
    }
    grid.rect.min = pos2(
        area.left() + inset,
        area.center().y - lines.len() as f32 * grid.cell.y * 0.5,
    );
    grid.paint_lines(
        &ui.painter_at(area.shrink(1.)),
        lines.iter().map(|l| (l, 0.)),
    );
    ui.painter().label_text(
        bar.left_center(),
        Align2::LEFT_CENTER,
        "Font preview",
        FontId::proportional(12.),
        p.sub,
    );
    if bar.width() > 240. {
        let grid = Grid::preview(ui.ctx(), bar, 11.);
        let mut x = bar.right();
        for (label, italic, bold) in [
            ("Bold", false, true),
            ("Italic", true, false),
            ("Regular", false, false),
        ] {
            let style = TextStyle {
                fg: Some(color(p.sub)),
                italic,
                bold,
                ..Default::default()
            };
            let mut bounds =
                Rect::from_center_size(pos2(x - grid.cell.x * 0.5, bar.center().y), grid.cell);
            for c in label.chars().rev() {
                grid.paint_cursor_glyph(
                    ui.painter(),
                    bounds,
                    c.encode_utf8(&mut [0; 4]),
                    &style,
                    1.,
                );
                bounds = bounds.translate(vec2(-grid.cell.x, 0.));
            }
            x = bounds.right() - 12.;
        }
    }
}

fn replay_bar(ui: &mut Ui, preview: &mut Preview, p: Palette, bar: Rect, now: f64) {
    let y = bar.center().y;
    for (x, text) in [(bar.left(), "Try"), (bar.left() + 46., "or")] {
        ui.painter().label_text(
            pos2(x, y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(12.),
            p.sub,
        );
    }
    for (x, w, label) in [
        (bar.left() + 31., 19., "G"),
        (bar.left() + 71., 25., "gg"),
        (bar.right() - 38., 76., "Replay"),
    ] {
        let key = label != "Replay";
        let rect = Rect::from_center_size(pos2(x, y), vec2(w, if key { 19. } else { 23. }));
        let response = ui.interact(rect, ui.id().with(label), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
        let active = response.hovered() || response.has_focus();
        let border = if active { p.accent } else { p.line };
        ui.painter().rect(
            rect,
            if key { 4 } else { 12 },
            if key { p.well } else { p.btn },
            (1., border),
            StrokeKind::Inside,
        );
        let mut center = rect.center();
        if !key {
            let origin = center - vec2(22., 0.);
            let curve = (0..=20)
                .map(|i| {
                    let a = (150. - 290. * i as f32 / 20.).to_radians();
                    origin + 4.4 * Vec2::angled(a)
                })
                .collect();
            ui.painter().add(Shape::line(curve, (1.2, p.ink)));
            ui.painter().add(Shape::line(
                vec![
                    origin + vec2(-4., -5.),
                    origin + vec2(-4., -2.),
                    origin + vec2(-1., -2.),
                ],
                (1.2, p.ink),
            ));
            center.x += 7.;
        }
        ui.painter().label_text(
            center,
            Align2::CENTER_CENTER,
            label,
            if key {
                FontId::monospace(11.)
            } else {
                FontId::proportional(12.)
            },
            p.ink,
        );
        if response.clicked() {
            preview.play(now, label == "G")
        }
        response.on_hover_cursor(CursorIcon::PointingHand);
    }
}

/// Longer than any effect at its longest lifetime setting.
const SAMPLE: f64 = 40.;

fn motion_sample(
    ui: &mut Ui,
    preview: &mut Preview,
    p: Palette,
    s: &CursorSettings,
    enabled: bool,
) {
    let (area, bar) = sample(ui, p, 122., 37.);
    let now = ui.input(|i| i.time);
    if preview.settings.as_ref() != Some(s) || !enabled {
        *preview = Preview {
            settings: Some(s.clone()),
            ..Default::default()
        };
    }
    ui.add_enabled_ui(enabled, |ui| replay_bar(ui, preview, p, bar, now));
    if enabled && ui.is_enabled() && !ui.ctx().wants_keyboard_input() {
        ui.input(|i| {
            for event in &i.events {
                // Normal text input arrives as a key/text pair. Consume it once.
                if let Event::Text(text) = event {
                    for ch in text.chars() {
                        preview.key(ch, now)
                    }
                }
            }
        });
    } else {
        preview.pending_g = None
    }
    if !ui.is_rect_visible(area) {
        return;
    }
    let painter = ui.painter_at(area.shrink(1.));
    let mut grid = Grid::preview(ui.ctx(), area, if area.width() < 310. { 12. } else { 14. });
    grid.cell.y = 20.;
    let inset = if area.width() < 310. { 8. } else { 15. };
    let width = (area.width() - 2. * inset).max(1.);
    grid.cell.x = grid.cell.x.min(width / 26.);
    let cols = (width / grid.cell.x) as usize;
    let lines: Vec<_> = snippet(p, cols.saturating_sub(3), true)
        .into_iter()
        .map(Some)
        .collect();
    grid.rect.min = pos2(area.left() + inset, area.center().y - 50.);
    let cell = |row: usize| {
        let end = lines[row].as_ref().map_or(0, |line| line.text.len() - 1);
        Rect::from_min_size(grid.pos(end, row), grid.cell)
    };
    let (from, to, glyph) = if preview.down {
        (cell(0), cell(4), ";")
    } else {
        (cell(4), cell(0), "]")
    };
    let ink = s.ink(p.accent);
    let line = Rect::from_x_y_ranges(area.x_range(), to.y_range());
    painter.rect_filled(line, 0, p.ink.gamma_multiply(0.045));
    grid.paint_lines(&painter, lines.iter().flatten().map(|l| (l, 0.)));
    // Freeze the opening frame until Replay. Reconstruct a single jump in
    // local grid coordinates so scrolling the dialog also moves its particles.
    let mut rect = to;
    let mut shaped = false;
    if enabled && preview.started.is_none_or(|t| now - t < SAMPLE) {
        let elapsed = preview.started.map_or_else(
            || {
                [
                    s.animation_length,
                    s.vfx_particle_lifetime,
                    s.vfx_particle_highlight_lifetime,
                ]
                .into_iter()
                .filter(|t| *t > 0.)
                .fold(0.2, f64::min)
                    * 0.13
            },
            |t| now - t,
        );
        let mut fx = Effects::default();
        fx.jump(
            s,
            Jump {
                from: from.center(),
                to: to.center(),
                cell: grid.cell,
                color: ink,
                now: 0.,
                duration: s.animation_length,
            },
        );
        let page = Page {
            grid: &grid,
            lines: &lines,
            background: p.well,
            rows: 0..lines.len(),
            cols: 3..cols,
            view: None,
        };
        // Nothing here can be edited, so act out a deletion and its undo.
        let undo = 1.1 * s.vfx_particle_lifetime;
        if s.has(Effect::Shatter) && s.vfx_particle_lifetime > 0. && preview.started.is_some() {
            let undone = elapsed >= undo;
            fx.rehearse(&page, 2, undone, if undone { undo } else { 0. });
        }
        let mut busy = fx.paint_text(&painter, s, &page, elapsed);
        busy |= fx.paint(&painter, s, grid.cell, ink, elapsed);
        match fx.body(&painter, s, to, elapsed) {
            Body::Plain => {
                rect = paint_trail(
                    &painter,
                    s,
                    to,
                    from.min - to.min,
                    ink,
                    elapsed,
                    s.animation_length,
                );
            }
            Body::Arrived => {}
            Body::Drawn => rect = Rect::NOTHING,
            Body::Shaped(shape) => {
                rect = shape;
                shaped = true;
            }
        }
        if preview.started.is_some() && (busy || shaped || elapsed < s.animation_length) {
            ui.ctx().request_repaint();
        }
    }
    painter.rect_filled(rect, 0, ink);
    if rect == to || shaped {
        let text = if s.has(Effect::Blood) { CREAM } else { p.well };
        grid.paint_cursor_glyph(
            &painter,
            to,
            glyph,
            &TextStyle {
                fg: Some(color(text)),
                ..Default::default()
            },
            1.,
        );
    }
}

pub(super) fn motion(ui: &mut Ui, d: &mut Dialog) {
    motion_sample(
        ui,
        &mut d.preview,
        d.palette,
        &d.draft.cursor,
        d.draft.motion && !d.reduced,
    );
}

pub(super) fn effects(ui: &mut Ui, d: &mut Dialog) {
    const KEY: &str = "cursor.vfx_mode";
    let p = d.palette;
    let width = ui.available_width();
    ui.add_space(22.);
    let (title, _) = ui.allocate_exact_size(vec2(width, 17.), Sense::hover());
    let title = title.shrink2(vec2(10., 0.));
    ui.painter().label_text(
        title.left_center(),
        Align2::LEFT_CENTER,
        "Effects",
        strong(ui, 13.),
        p.ink,
    );
    let lock = d.locks.get(KEY);
    let hint = lock.map_or_else(
        || "Choose any combination".to_owned(),
        |source| format!("Set by {source}"),
    );
    ui.painter().label_text(
        title.right_center(),
        Align2::RIGHT_CENTER,
        hint,
        FontId::proportional(11.),
        p.sub,
    );
    ui.add_space(9.);
    let cols = if width >= 447. {
        6
    } else if width >= 235. {
        3
    } else {
        2
    };
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 11. + 73. * EFFECTS.len().div_ceil(cols) as f32),
        Sense::hover(),
    );
    ui.painter().rect_filled(rect, 12, p.card);
    let found = d.find == Some(KEY);
    if found {
        d.find = None;
        response.scroll_to_me(Some(Align::Center));
    }
    super::controls::search_glow(ui, p, response.id, rect, found);
    let pitch = (width - 11.) / cols as f32;
    let selected = &mut d.draft.cursor.vfx_mode;
    ui.add_enabled_ui(lock.is_none(), |ui| {
        for (i, (mode, name, info)) in EFFECTS.iter().copied().enumerate() {
            let at = rect.min
                + vec2(
                    10. + pitch * (i % cols) as f32,
                    12. + 73. * (i / cols) as f32,
                );
            let area = Rect::from_min_size(at, vec2(pitch - 9., 65.));
            let tile = Rect::from_min_size(at, vec2(pitch - 9., 43.));
            let response = ui.interact(area, ui.id().with(name), Sense::click());
            let mut active = selected.contains(&mode);
            if response.clicked() {
                if active {
                    selected.retain(|x| *x != mode)
                } else {
                    selected.push(mode)
                }
                active = !active;
                ui.ctx().request_repaint();
            }
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), active, name)
            });
            let painter = ui.painter();
            painter.rect_filled(tile, 9, p.well);
            if active || response.has_focus() || response.hovered() {
                let stroke = if active || response.has_focus() {
                    (2., p.accent)
                } else {
                    (1., p.track)
                };
                painter.rect_stroke(tile.expand(2.), 10, stroke, StrokeKind::Middle);
            }
            if active {
                let at = tile.right_top() + vec2(-2., 2.);
                painter.circle_filled(at, 7., p.accent);
                painter.add(Shape::line(
                    vec![at + vec2(-3., 0.), at + vec2(-1., 2.), at + vec2(3., -2.)],
                    (1.2, Color32::WHITE),
                ));
            }
            effect_icon(painter, tile.center(), mode, p.accent);
            let font = if active {
                strong(ui, 11.)
            } else {
                FontId::proportional(11.)
            };
            painter.label_text(
                tile.center_bottom() + vec2(0., 14.),
                Align2::CENTER_CENTER,
                name,
                font,
                p.ink,
            );
            response
                .on_hover_text(info)
                .on_hover_cursor(CursorIcon::PointingHand);
        }
    });
    let chosen: Vec<_> = EFFECTS
        .iter()
        .filter(|(m, _, _)| selected.contains(m))
        .collect();
    let note = if d.reduced {
        "System Reduce Motion pauses the animation.".into()
    } else if !d.draft.motion {
        "Motion is off. Your effects are still selected.".into()
    } else {
        match chosen.as_slice() {
            [] => "No effects selected. Cursor stretch works on its own.".into(),
            [(_, _, info)] => info.to_string(),
            _ => chosen
                .iter()
                .map(|(_, name, _)| *name)
                .collect::<Vec<_>>()
                .join(" + "),
        }
    };
    ui.add_space(9.);
    Frame::NONE
        .inner_margin(Margin::symmetric(10, 0))
        .show(ui, |ui| {
            super::labels::caption(ui, note, FontId::proportional(12.), p.sub);
        });
}

/// Small illustrations in the chooser remain legible even with motion disabled.
fn effect_icon(p: &Painter, center: Pos2, effect: Effect, color: Color32) {
    let pt = |x: f32, y: f32| center + vec2(x, y);
    let faint = color.gamma_multiply(0.38);
    let end = pt(18., -6.);
    let at = match effect {
        Effect::Railgun => {
            let start = pt(-20., 8.);
            p.line_segment([start, end], (1., faint));
            for i in 0..18 {
                let t = i as f32 / 18.;
                let offset = (4. * std::f32::consts::PI * t).sin() * 6.;
                p.circle_filled(start.lerp(end, t) - vec2(0., offset), 1.15, color);
            }
            end
        }
        Effect::Torpedo => {
            for (a, b) in [
                (pt(-20., 4.), pt(-12., 2.)),
                (pt(-4., 0.), end),
                (pt(-14., 9.), end),
                (pt(4., 5.), end),
            ] {
                p.line_segment([a, b], (1.3, color.gamma_multiply(0.6)));
            }
            end
        }
        Effect::PixieDust => {
            for (origin, size) in [(pt(-12., 0.), 6.), (pt(0., -6.), 5.), (pt(5., 5.), 4.)] {
                for axis in [Vec2::X, Vec2::Y] {
                    let long = axis * size;
                    let short = axis.rot90() * size * 0.22;
                    p.add(Shape::convex_polygon(
                        vec![origin + long, origin + short, origin - long, origin - short],
                        color,
                        Stroke::NONE,
                    ));
                }
            }
            for point in [pt(-20., 7.), pt(-8., 9.), pt(-3., 3.), pt(8., -5.)] {
                p.circle_filled(point, 1., color);
            }
            end
        }
        Effect::SonicBoom => {
            p.circle_filled(center, 12., color.gamma_multiply(0.20));
            p.circle_filled(center, 8., color.gamma_multiply(0.28));
            center
        }
        Effect::Ripple => {
            p.circle_stroke(center, 12., (1.35, faint));
            p.circle_stroke(center, 8., (1.35, color));
            center
        }
        Effect::Wireframe => {
            for (size, tint) in [(vec2(20., 24.), faint), (vec2(13., 17.), color)] {
                p.rect_stroke(
                    Rect::from_center_size(center, size),
                    0,
                    (1.35, tint),
                    StrokeKind::Middle,
                );
            }
            center
        }
        Effect::Blood => {
            // The drop from the logo, with one run below it.
            let mut outline = vec![pt(0., -13.)];
            outline.extend((0..=16).map(|i| {
                let a = -0.5 + (std::f32::consts::PI + 1.) * i as f32 / 16.;
                pt(0., 1.) + Vec2::angled(a) * 7.5
            }));
            let red = CursorSettings {
                vfx_mode: vec![effect],
                ..Default::default()
            }
            .ink(color);
            p.add(Shape::convex_polygon(outline, red, Stroke::NONE));
            p.line_segment([pt(2., 7.), pt(2., 14.)], (2., red));
            return;
        }
        Effect::Portal => {
            for (y, tint) in [(-9., color), (9., faint)] {
                p.add(epaint::EllipseShape::stroke(
                    pt(0., y),
                    vec2(13., 3.8),
                    Stroke::new(1.35_f32, tint),
                ));
            }
            center
        }
        Effect::Tesla => {
            let bolt = vec![
                pt(-20., 8.),
                pt(-11., 0.),
                pt(-7., 5.),
                pt(1., -5.),
                pt(5., 1.),
                end,
            ];
            p.add(Shape::line(bolt, (1.5, color)));
            p.add(Shape::line(
                vec![pt(-7., 5.), pt(0., 7.), pt(5., 12.)],
                (1., faint),
            ));
            end
        }
        Effect::Silk => {
            let ribbon = |shift: f32| {
                (0..=24)
                    .map(|i| {
                        let t = i as f32 / 24.;
                        let y = (t * 7.5).sin() * 8. * (1. - 0.4 * t) + shift * (1. - t);
                        pt(-20. + 38. * t, y - 6. * t)
                    })
                    .collect::<Vec<_>>()
            };
            p.add(Shape::line(ribbon(4.), (1., faint)));
            p.add(Shape::line(ribbon(0.), (1.5, color)));
            pt(18., 0.)
        }
        Effect::Wake => {
            for (x, push) in [(-16., 2.), (-8., 6.), (0., 9.), (8., 6.)] {
                for side in [-1., 1.] {
                    let at = pt(x, side * (4. + push));
                    p.line_segment([at, at + vec2(5., 0.)], (1.6, faint));
                }
            }
            p.line_segment([pt(-20., 0.), pt(12., 0.)], (1., color));
            pt(17., 0.)
        }
        Effect::Shatter => {
            for (x, y, turn) in [
                (-17., -7., 0.),
                (-9., -4., 0.5),
                (-1., 1., 1.2),
                (6., 7., 2.),
                (-6., 9., 2.6),
            ] {
                let half = Vec2::angled(turn) * 3.;
                let at = pt(x, y);
                p.line_segment([at - half, at + half], (2., color.gamma_multiply(0.7)));
            }
            pt(17., -7.)
        }
        Effect::None => return,
    };
    p.rect_filled(Rect::from_center_size(at, vec2(5., 9.)), 0, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_jumps_both_ways_without_touching_ime_or_animating_at_rest() {
        let ctx = Context::default();
        let mut state = Preview::default();
        let s = CursorSettings {
            vfx_mode: vec![Effect::Railgun],
            ..Default::default()
        };
        let p = Palette::new(false);
        let mut frame = |time, key: &str, enabled| {
            let events = if key.is_empty() {
                vec![]
            } else {
                vec![Event::Text(key.into())]
            };
            ctx.begin_pass(RawInput {
                time: Some(time),
                events,
                ..Default::default()
            });
            CentralPanel::default().show(&ctx, |ui| {
                ui.set_width(478.);
                motion_sample(ui, &mut state, p, &s, enabled);
            });
            let out = ctx.end_pass();
            assert!(out.platform_output.ime.is_none());
            let particle = out
                .shapes
                .iter()
                .any(|e| matches!(e.shape, Shape::Circle(_)));
            let y = out
                .shapes
                .iter()
                .find_map(|e| match &e.shape {
                    Shape::Rect(r) if r.fill == p.accent => Some(r.rect.center().y),
                    _ => None,
                })
                .unwrap();
            let repaint = out.viewport_output[&ViewportId::ROOT]
                .repaint_delay
                .is_zero();
            (particle, y, repaint)
        };
        // Allow the initial egui sizing pass to settle.
        frame(0., "", true);
        let (still, top, redraw) = frame(1., "", true);
        assert!(still && !redraw);
        let (down, bottom, redraw) = frame(2., "G", true);
        assert!(down && redraw && bottom > top);
        let (waiting, y, _) = frame(3., "g", true);
        assert!(!waiting && y == bottom);
        let (up, y, redraw) = frame(3.2, "g", true);
        assert!(up && redraw && y == top);
        let (disabled, y, _) = frame(3.3, "G", false);
        assert!(!disabled && y == top);
    }
}
