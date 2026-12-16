//! Startup preferences use the dialog draft. File associations belong to
//! the operating system and are changed only by an explicit separate action.
use super::{
    controls::{confirm_action, divider, search_glow, section, toggle},
    labels::caption,
    *,
};
use crate::{
    associations::{Defaults, Kind},
    launcher::{self, Picker},
};

#[derive(Default)]
pub(super) struct General {
    picker: Picker,
    apps: Defaults,
}
impl General {
    pub(super) fn accept_folder(&mut self, draft: &mut Settings, locks: &BTreeMap<String, String>) {
        if let Some(folder) = self.picker.take() {
            if !locks.contains_key("default_directory") {
                draft.default_directory = launcher::display(&folder);
            }
        }
    }
}

fn row(ui: &mut Ui, p: Palette, name: &str, hint: &str, control: impl FnOnce(&mut Ui)) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 53.), Sense::hover());
    let mut item = ui.new_child(
        UiBuilder::new()
            .max_rect(r)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let mut copy = item.new_child(
        UiBuilder::new()
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
    );
    copy.add_space(10.);
    caption(&mut copy, name, FontId::proportional(13.), p.ink);
    copy.add_space(2.);
    caption(&mut copy, hint, FontId::proportional(11.), p.sub);
    item.with_layout(Layout::right_to_left(Align::Center), control);
    r
}

pub(super) fn show(ui: &mut Ui, d: &mut Dialog) {
    let p = d.palette;
    let find = d.find.take();
    section(ui, p, "Software Update", 4., |ui| {
        use crate::updates::Mode;
        row(
            ui,
            p,
            concat!("Revide ", env!("CARGO_PKG_VERSION")),
            "Stable releases · daily",
            |ui| {
                ui.add_enabled_ui(!d.locks.contains_key("updates"), |ui| {
                    let mode = &mut d.draft.updates;
                    let choice = ComboBox::from_id_salt("update-mode")
                        .selected_text(mode.label())
                        .show_ui(ui, |ui| {
                            for value in [Mode::Auto, Mode::Download, Mode::Notify, Mode::Off] {
                                ui.selectable_value(mode, value, value.label());
                            }
                        });
                    if find == Some("updates") {
                        choice.response.scroll_to_me(None);
                    }
                });
            },
        );
        if ui.button("Check for Updates…").clicked() {
            crate::updates::request_check(ui.ctx());
        }
    });
    section(ui, p, "Workspace chooser", 4., |ui| {
        let lock = d.locks.get("default_directory");
        ui.add_space(11.);
        let name = if let Some(from) = lock {
            format!("Starting folder · Set by {from}")
        } else {
            "Starting folder".into()
        };
        caption(ui, name, FontId::proportional(13.), p.ink);
        ui.add_space(6.);
        let dir = &mut d.draft.default_directory;
        ui.add_enabled_ui(lock.is_none() && !d.general.picker.active(), |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(
                    TextEdit::singleline(dir)
                        .font(TextStyle::Body)
                        .desired_width(ui.available_width() - 100.)
                        .margin(Margin::symmetric(8, 5))
                        .hint_text("~/code"),
                );
                ui.ctx()
                    .accesskit_node_builder(field.id, |n| n.set_label("Starting folder"));
                if find == Some("default_directory") {
                    field.scroll_to_me(None);
                    field.request_focus();
                }
                if ui.button("Choose…").clicked() {
                    d.general.picker.start(ui.ctx(), launcher::base(dir), true);
                }
            });
        });
        ui.add_space(6.);
        caption(
            ui,
            "Open dialogs and relative paths start here. Use ~ for your home folder.",
            FontId::proportional(11.),
            p.sub,
        );
        ui.add_space(10.);
        ui.separator();
        let lock = d.locks.get("remember_workspaces");
        let hint = lock.map_or_else(
            || "Keep up to 12 folders on this device.".into(),
            |from| format!("Set by {from}"),
        );
        let title = "Remember recent workspaces";
        let area = row(ui, p, title, &hint, |ui| {
            ui.add_enabled_ui(lock.is_none(), |ui| {
                let (_, r) = ui.allocate_space(vec2(36., 24.));
                let res = toggle(ui, p, r, &mut d.draft.remember_workspaces, title);
                if find == Some("remember_workspaces") && res.enabled() {
                    res.request_focus();
                }
            });
        });
        search_glow(
            ui,
            p,
            Id::new("remember_workspaces"),
            area,
            find == Some("remember_workspaces"),
        );
    });

    let apps = &mut d.general.apps;
    apps.poll(ui.ctx());
    let group = ui.scope(|ui| {
        section(ui, p, "Default text editor", 22., |ui| {
            for (i, &kind) in Kind::ALL.iter().enumerate() {
                let state = apps.status(kind);
                let hint = match state {
                    Some(Ok(status)) => format!(
                        "Opens with {}",
                        status.current.as_deref().unwrap_or("no assigned app")
                    ),
                    Some(Err(_)) => "Couldn’t read the default app".into(),
                    None => "Checking system settings…".into(),
                };
                let ours = state.is_some_and(|s| s.as_ref().is_ok_and(|s| s.ours));
                let error = state
                    .and_then(|s| s.as_ref().err())
                    .map(|e| format!("{e:#}"));
                let enabled = !apps.busy() && state.is_some() && (cfg!(windows) || error.is_none());
                if i > 0 {
                    divider(
                        ui,
                        Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 0.)),
                        p,
                    );
                }
                ui.push_id(i, |ui| {
                    row(ui, p, kind.label(), &hint, |ui| {
                        if ours {
                            caption(ui, "Default", FontId::proportional(12.), p.sub);
                        } else if cfg!(windows) {
                            if ui.add_enabled(enabled,Button::new("Default Apps…")).clicked() {
                                apps.apply(ui.ctx(),kind);
                            }
                        } else {
                            let action=ui.add_enabled(enabled,Button::new("Make Default…"));
                            let (title, detail)=match kind {
                                Kind::Plain => ("Use Revide for plain text?", "This changes your system default for plain text files."),
                                #[cfg(target_os = "macos")]
                                Kind::OtherText=>("Use Revide as the text fallback?", "macOS will use Revide for text formats without a more specific default."),
                            };
                            if enabled && confirm_action(ui,p,&action,title,detail,"Use Revide"){
                                apps.apply(ui.ctx(),kind);
                            }
                        }
                    });
                    if let Some(error) = error {
                        caption(ui, error, FontId::proportional(12.), p.accent);
                        ui.add_space(6.);
                    }
                });
            }
        });
    });
    if find == Some("associations") {
        group.response.scroll_to_me(None);
    }
    ui.add_space(8.);
    let help = if cfg!(target_os = "macos") {
        "Text fallback covers text formats without a more specific default. Changes apply to macOS immediately."
    } else if cfg!(windows) {
        "Choose Revide for .txt in Windows Default Apps. If needed, browse to revide.exe."
    } else {
        "Changes apply to plain text (text/plain) in your desktop environment."
    };
    caption(ui, help, FontId::proportional(12.), p.sub);
    ui.add_space(8.);
    if let Some(message) = &apps.message {
        caption(ui, message, FontId::proportional(12.), p.ink);
        ui.add_space(8.);
    }
    if ui
        .add_enabled(!apps.busy(), Button::new("Refresh defaults"))
        .clicked()
    {
        apps.refresh(ui.ctx());
    }
}
