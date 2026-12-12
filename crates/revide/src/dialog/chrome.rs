use super::labels::Labels;
use super::*;

fn tile(origin: Pos2, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(origin + vec2(x, y), vec2(w, h))
}

fn button(ui: &Ui, rect: Rect, label: &str) -> Response {
    let response = ui.interact(rect, ui.id().with(label), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.),
            6,
            ui.visuals().selection.stroke,
            StrokeKind::Outside,
        );
    }
    response
}

// In the full-size macOS content view, leave the system traffic lights
// (85 × 30) and the back/forward control out of the draggable area.
#[cfg(target_os = "macos")]
fn drag_titlebar(ui: &Ui, rect: Rect, history: Rect) {
    let regions = [
        tile(rect.min, 0., 30., 85., 23.),
        tile(rect.min, 85., 0., history.left() - rect.left() - 85., 53.),
        tile(
            pos2(history.right(), rect.top()),
            0.,
            0.,
            rect.right() - history.right(),
            53.,
        ),
    ];
    for (i, area) in regions.into_iter().enumerate() {
        let drag = ui.interact(
            area,
            ui.id().with(("titlebar", i)),
            Sense::drag() - Sense::focusable_noninteractive(),
        );
        if drag.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
}

impl Dialog {
    pub(super) fn chrome(&mut self, ui: &mut Ui, rect: Rect) -> Rect {
        let width = if rect.width() < 685. { 185. } else { 215. };
        let left = tile(rect.min, 0., 0., width, rect.height());
        let p = self.palette;
        let radius = if self.embedded { 16 } else { 0 };
        ui.painter().rect_filled(
            left,
            CornerRadius {
                nw: radius,
                sw: radius,
                ..CornerRadius::ZERO
            },
            p.rail,
        );
        let row = left.right_top();
        let history = tile(row, 8., 8., 74., 36.);
        if self.embedded {
            let close = tile(rect.right_top(), -37., 11., 30., 30.);
            if button(ui, close, "Close settings").clicked() {
                ui.close();
            }
            ui.painter().label_text(
                close.center(),
                Align2::CENTER_CENTER,
                "×",
                FontId::proportional(21.),
                p.sub,
            );
        }
        #[cfg(target_os = "macos")]
        if !self.embedded {
            drag_titlebar(ui, rect, history);
        }
        ui.painter().rect(
            history,
            20,
            p.rail,
            Stroke::new(1.0_f32, p.line),
            StrokeKind::Outside,
        );
        ui.painter().vline(
            history.center().x,
            history.shrink(9.).y_range(),
            Stroke::new(1.0_f32, p.track),
        );
        for (step, label) in [(-1isize, "Back"), (1, "Forward")] {
            let a = step as f32;
            let c = history.center() + vec2(a * history.width() * 0.25, 0.);
            let target = self
                .index
                .checked_add_signed(step)
                .filter(|i| *i < self.history.len());
            let color = if target.is_some() {
                p.ink
            } else {
                p.sub.gamma_multiply(0.5)
            };
            ui.painter().line(
                vec![
                    c + vec2(-3. * a, -6.),
                    c + vec2(3. * a, 0.),
                    c + vec2(-3. * a, 6.),
                ],
                Stroke::new(1.6_f32, color),
            );
            if let Some(index) = target {
                let b = Rect::from_center_size(c, vec2(history.width() * 0.5, 36.));
                if button(ui, b, label).clicked() {
                    self.index = index;
                    self.page = self.history[index];
                    self.find = None;
                    self.query.clear();
                }
            }
        }
        self.rail(ui, left);
        ui.painter().label_text(
            pos2(history.right() + 12., history.center().y),
            Align2::LEFT_CENTER,
            self.page.name(),
            strong(ui, 15.),
            p.title,
        );
        Rect::from_min_max(row + vec2(0., 53.), rect.max)
    }

    fn rail(&mut self, ui: &mut Ui, rect: Rect) {
        let p = self.palette;
        let mut y = if !self.embedded && cfg!(target_os = "macos") {
            56.
        } else {
            4.
        };
        let mut choose = false;
        let field = tile(rect.min, 10., y + 8., rect.width() - 20., 28.);
        let focus = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F));
        let mut search = ui.new_child(UiBuilder::new().max_rect(field));
        ui.painter().rect_filled(field, 15, p.card);
        let c = field.left_center() + vec2(16., -1.);
        ui.painter()
            .circle_stroke(c, 5., Stroke::new(1.5_f32, p.sub));
        ui.painter().line_segment(
            [c + vec2(4., 4.), c + vec2(8., 8.)],
            Stroke::new(1.6_f32, p.sub),
        );
        let id = ui.id().with("settings-query");
        if !self.query.is_empty() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.query.clear();
        }
        let text = tile(field.min, 33., 0., field.width() - 57., 28.);
        let input = search
            .put(
                text,
                TextEdit::singleline(&mut self.query)
                    .id(id)
                    .frame(false)
                    .margin(Margin::ZERO)
                    .vertical_align(Align::Center),
            )
            .on_hover_text("Find a setting by name or TOML key");
        if self.query.is_empty() {
            ui.painter().label_text(
                text.left_center(),
                Align2::LEFT_CENTER,
                "Search Settings",
                FontId::proportional(13.),
                p.sub,
            );
        }
        ui.ctx()
            .accesskit_node_builder(input.id, |node| node.set_label("Search Settings"));
        if focus {
            input.request_focus();
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
                let start = text::CCursor::new(0);
                let end = text::CCursor::new(self.query.chars().count());
                state
                    .cursor
                    .set_char_range(Some(text::CCursorRange::two(start, end)));
                state.store(ui.ctx(), id);
            }
        }
        let down =
            input.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
        if input.has_focus() {
            ui.painter().rect_stroke(
                field,
                15,
                Stroke::new(1.6_f32, p.accent),
                StrokeKind::Outside,
            );
        }
        if !self.query.is_empty() {
            let clear = tile(field.right_top(), -25., 2., 24., 24.);
            if button(ui, clear, "Clear search").clicked() {
                self.query.clear();
                input.request_focus();
            }
            ui.painter().label_text(
                clear.center(),
                Align2::CENTER_CENTER,
                "×",
                FontId::proportional(16.),
                p.sub,
            );
            choose = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        }
        y += 40.;
        let icon = tile(rect.min, 19., y + 13., 30., 30.);
        ui.painter().image(
            self.icon.id(),
            icon,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        let at = icon.right_center() + vec2(8., -7.);
        ui.painter().label_text(
            at,
            Align2::LEFT_CENTER,
            "Revide",
            FontId::proportional(13.),
            p.ink,
        );
        ui.painter().label_text(
            at + vec2(0., 15.),
            Align2::LEFT_CENTER,
            "Desktop settings",
            FontId::proportional(11.),
            p.sub,
        );
        y += 66.;
        let pad = 10.;
        let list = tile(
            rect.min,
            pad,
            y,
            rect.width() - pad * 2.,
            rect.height() - y - 50.,
        );
        let mut nav = ui.new_child(
            UiBuilder::new()
                .max_rect(list)
                .layout(Layout::top_down(Align::Min)),
        );
        let query = self.query.trim().to_lowercase();
        ScrollArea::vertical()
            .id_salt(("settings-rail", &query))
            .auto_shrink([false, false])
            .show(&mut nav, |ui| {
                if query.is_empty() {
                    for page in Page::ALL {
                        if page == Page::Configuration {
                            ui.add_space(13.);
                        }
                        self.category(ui, page, down && page == Page::ALL[0]);
                    }
                } else {
                    let matches = results(&query);
                    if matches.is_empty() {
                        ui.label("No matching settings");
                    }
                    for (i, (page, title, key)) in matches.into_iter().enumerate() {
                        let r = ui
                            .add_sized(
                                [ui.available_width(), 32.],
                                Button::new(title).wrap().fill(p.rail),
                            )
                            .on_hover_text(page.name());
                        if down && i == 0 {
                            r.request_focus();
                        }
                        if r.has_focus() {
                            ui.painter().rect_stroke(
                                r.rect,
                                8,
                                ui.visuals().selection.stroke,
                                StrokeKind::Inside,
                            );
                        }
                        if r.gained_focus() {
                            r.scroll_to_me(None);
                        }
                        if r.clicked() || (choose && i == 0) {
                            self.navigate(page, key);
                            break;
                        }
                    }
                }
            });
        let theme_btn = tile(rect.left_bottom(), 18., -41., 60., 26.);
        ui.painter().rect_filled(theme_btn, 16, p.card);
        for (i, (dark, label)) in [(false, "Light preview"), (true, "Dark preview")]
            .into_iter()
            .enumerate()
        {
            let x = 30. * i as f32;
            let b = tile(theme_btn.min, x + 2., 2., 26., 22.);
            let r = button(ui, b, label).on_hover_text(label);
            ui.ctx()
                .accesskit_node_builder(r.id, |node| node.set_selected(dark == p.dark));
            let bg = if dark == p.dark || r.hovered() {
                p.well
            } else {
                p.card
            };
            ui.painter().rect_filled(b, 14, bg);
            let c = b.center();
            if dark {
                ui.painter().circle_filled(c, 5., p.sub);
                ui.painter().circle_filled(c + vec2(2., -2.), 4.3, bg);
            } else {
                ui.painter()
                    .circle_stroke(c, 2.5, Stroke::new(1.3_f32, p.sub));
                for i in 0..8 {
                    let ray = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                    ui.painter()
                        .line_segment([c + 4.5 * ray, c + 6. * ray], Stroke::new(1.1_f32, p.sub));
                }
            }
            if r.clicked() {
                self.palette = Palette::new(dark);
            }
        }
        ui.painter().label_text(
            theme_btn.right_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            "Preview theme",
            FontId::proportional(11.),
            p.sub,
        );
    }

    fn category(&mut self, ui: &mut Ui, page: Page, focus: bool) {
        let p = self.palette;
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::click());
        let selected = self.page == page;
        r.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::SelectableLabel,
                ui.is_enabled(),
                selected,
                page.name(),
            )
        });
        if focus {
            r.request_focus();
        }
        if r.clicked() {
            self.navigate(page, None);
        }
        if selected || r.hovered() || r.has_focus() {
            ui.painter().rect_filled(rect, 8, p.sel);
        }
        if r.has_focus() {
            ui.painter()
                .rect_stroke(rect, 8, ui.visuals().selection.stroke, StrokeKind::Inside);
        }
        let c = rect.left_center() + vec2(20., 0.);
        let color = rgb(match page {
            Page::General => 0x8c939c,
            Page::Appearance => 0x5882ee,
            Page::Motion => 0xe83c53,
            Page::Keyboard => 0x88919e,
            Page::Configuration => 0x369b89,
        });
        let painter = ui.painter();
        let b = Rect::from_center_size(c, Vec2::splat(20.));
        painter.rect_filled(b, 6, color);
        let white = Color32::WHITE;
        match page {
            Page::General => {
                let stroke = Stroke::new(1.3_f32, white);
                painter.circle_stroke(c, 5.2, stroke);
                painter.circle_stroke(c, 2., stroke);
                for i in 0..8 {
                    let ray = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                    painter.line_segment([c + 4.8 * ray, c + 7. * ray], stroke);
                }
            }
            Page::Appearance => {
                painter.label_text(c, Align2::CENTER_CENTER, "Aa", strong(ui, 11.), white);
            }
            Page::Configuration => {
                // Center the mark by its geometry, independent of the typeface's baseline.
                for side in [-1., 1.] {
                    painter.line(
                        vec![
                            c + vec2(4.0 * side, -3.3),
                            c + vec2(7.3 * side, 0.),
                            c + vec2(4. * side, 3.3),
                        ],
                        Stroke::new(1.5_f32, white),
                    );
                }
                painter.line_segment(
                    [c + vec2(-1.6, 5.4), c + vec2(1.6, -5.4)],
                    Stroke::new(1.5_f32, white),
                );
            }
            Page::Keyboard => {
                let stroke = Stroke::new(1.35_f32, white);
                for side in [-1., 1.] {
                    let offset = side * 2.45;
                    painter.hline((c.x - 4.6)..=(c.x + 4.6), c.y + offset, stroke);
                    painter.vline(c.x + offset, (c.y - 4.6)..=(c.y + 4.6), stroke);
                    for other in [-1., 1.] {
                        let center = c + vec2(4.6 * side, 4.6 * other);
                        let arc = (0..=18)
                            .map(|i| {
                                let t = i as f32 * std::f32::consts::PI / 12.;
                                center - vec2(t.cos() * side, -t.sin() * other) * 2.15
                            })
                            .collect();
                        painter.line(arc, stroke);
                    }
                }
            }
            Page::Motion => {
                painter.rect_filled(tile(c, 1., -6., 5., 12.), 1, white);
                for (x, y) in [(-6., -3.), (-4., 0.), (-7., 3.)] {
                    painter.hline((c.x + x)..=c.x - 1., c.y + y, Stroke::new(1.3_f32, white));
                }
            }
        }
        let font = if selected {
            strong(ui, 13.)
        } else {
            FontId::proportional(13.)
        };
        painter.label_text(
            c + vec2(19., 0.),
            Align2::LEFT_CENTER,
            page.name(),
            font,
            p.ink,
        );
        ui.add_space(2.);
    }
}

fn results(query: &str) -> Vec<(Page, &'static str, Option<&'static str>)> {
    let matches = |text: &str| text.to_lowercase().contains(query);
    let pages = Page::ALL
        .into_iter()
        .filter(|page| {
            matches(page.name()) || (*page == Page::Configuration && matches("revide.toml"))
        })
        .map(|page| (page, page.name(), None));
    let rows = controls::rows()
        .filter(|(key, title, _)| {
            matches(key)
                || matches(title)
                || (*key == "default_directory" && matches("launcher base directory chooser"))
                || (*key == "option_as_alt" && matches("agent shortcut"))
        })
        .map(|(key, title, page)| (page, title, Some(key)));
    let effects = preview::EFFECTS
        .iter()
        .filter(|(_, label, _)| matches(label))
        .map(|(_, label, _)| (Page::Motion, *label, Some("cursor.vfx_mode")));
    let defaults =
        matches("default editor plain text .txt text fallback file associations open with")
            .then_some((Page::General, "Default text editor", Some("associations")));
    pages.chain(rows).chain(effects).chain(defaults).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_exposes_categories_and_keyboard_search_to_accesskit() {
        let tmp = tempfile::tempdir().unwrap();
        let source = crate::settings::tests::source(tmp.path(), Default::default());
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut d = Dialog::open(&ctx, &source, false, Page::Motion).unwrap();
        let frame = |d: &mut Dialog, events| {
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(650., 440.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        d.palette.apply(ui);
                        d.chrome(ui, ui.max_rect());
                    });
                },
            );
            output.platform_output.accesskit_update.unwrap()
        };
        d.embedded = false;
        let native = frame(&mut d, vec![]);
        assert!(!native
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Close settings")));
        d.embedded = true;
        let tree = frame(&mut d, vec![]);
        let labels: Vec<_> = tree
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label())
            .collect();
        for page in Page::ALL {
            assert!(labels.contains(&page.name()));
        }
        assert!(labels.contains(&"Search Settings"));
        assert!(labels.contains(&"Close settings"));
        let key = |key, modifiers| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        frame(&mut d, vec![key(Key::F, Modifiers::COMMAND)]);
        frame(&mut d, vec![Event::Text("font_size".into())]);
        frame(&mut d, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        frame(&mut d, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(d.page, Page::Appearance);
        assert_eq!(d.find, Some("font_size"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn titlebar_drag_leaves_the_native_buttons_and_history_alone() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(752., 604.));
        let history = tile(Pos2::ZERO, 223., 8., 74., 36.);
        for (x, draggable) in [(23., false), (151., true), (245., false), (450., true)] {
            let ctx = Context::default();
            let frame = |events| {
                ctx.run(
                    RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default()
                            .frame(Frame::NONE)
                            .show(ctx, |ui| drag_titlebar(ui, screen, history));
                    },
                )
            };
            let pos = pos2(x, 18.);
            let _ = frame(vec![Event::PointerMoved(pos)]);
            let out = frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            let drags = out.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|c| matches!(c, ViewportCommand::StartDrag));
            assert_eq!(drags, draggable, "x = {x}");
        }
    }
}
