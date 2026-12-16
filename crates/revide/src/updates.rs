//! The UI owns update policy. Workers may stage files but never install them.
mod install;
use crate::{bridge::Request, grid::Grid};
use eframe::egui::*;
use install::{Session, Staged};
use red::update::DesktopRelease;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Auto,
    Download,
    Notify,
    Off,
}
impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Install on quit",
            Self::Download => "Download only",
            Self::Notify => "Notify only",
            Self::Off => "Off",
        }
    }
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking,
    Current,
    Available,
    Downloading(u8),
    Ready(Staged),
    Failed(String),
}

enum Event {
    Checked(Option<DesktopRelease>),
    Progress(u8),
    Ready(Staged),
    Failed(String),
}

#[derive(Default)]
pub struct Updates {
    session: Option<Session>,
    next: Option<Instant>,
    state: State,
    release: Option<DesktopRelease>,
    receiver: Option<mpsc::Receiver<Event>>,
    open: bool,
    close_settings: bool,
    pub general: bool,
    icon: Option<TextureHandle>,
    pub position: Option<(usize, usize)>,
    pub reserved: bool,
    pub restart: bool,
    pub blocked: Option<String>,
}

pub fn request_check(ctx: &Context) {
    ctx.data_mut(|d| d.insert_temp(Id::new("revide-check"), true));
    ctx.request_repaint_of(ViewportId::ROOT);
}

const DAY: Duration = Duration::from_secs(86400);

impl Updates {
    pub fn start() -> Self {
        let session = Session::start().ok();
        let elapsed = session
            .as_ref()
            .and_then(|s| s.stamp.metadata().ok()?.modified().ok()?.elapsed().ok());
        Self {
            session,
            next: Some(
                Instant::now()
                    + elapsed.map_or(Duration::from_secs(3), |age| DAY.saturating_sub(age)),
            ),
            ..Self::default()
        }
    }

    fn worker(
        &mut self,
        ctx: &Context,
        job: impl FnOnce(&tokio::runtime::Runtime, &dyn Fn(Event)) -> anyhow::Result<Event>
            + Send
            + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let emit = |event| {
                if tx.send(event).is_ok() {
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
            };
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| job(&rt, &emit));
            emit(result.unwrap_or_else(|e| Event::Failed(format!("{e:#}"))));
        });
    }

    fn check(&mut self, ctx: &Context) {
        self.next = Some(Instant::now() + DAY);
        self.state = State::Checking;
        self.release = None;
        self.worker(ctx, |rt, _| {
            Ok(Event::Checked(rt.block_on(red::update::check_desktop())?))
        });
    }

    fn download(&mut self, ctx: &Context) {
        let Some(root) = self.session.as_ref().and_then(Session::root) else {
            return;
        };
        let Some(release) = self.release.clone() else {
            return;
        };
        self.state = State::Downloading(0);
        self.worker(ctx, move |rt, emit| {
            let archive = rt.block_on(release.download(|n| emit(Event::Progress(n))))?;
            Ok(Event::Ready(Staged::prepare(
                root,
                archive,
                &release.version(),
            )?))
        });
    }

    pub fn poll(&mut self, ctx: &Context, mode: Mode, command: bool) {
        let manual = ctx
            .data_mut(|d| d.remove_temp::<bool>(Id::new("revide-check")))
            .unwrap_or(false)
            || command;
        if manual {
            self.close_settings = true;
            self.open = true;
            if matches!(self.state, State::Idle | State::Current | State::Failed(_)) {
                self.check(ctx);
            }
        } else if mode != Mode::Off && self.next.is_some() && !cfg!(debug_assertions) {
            let wait = self.next.unwrap().saturating_duration_since(Instant::now());
            if wait.is_zero()
                && matches!(
                    self.state,
                    State::Idle | State::Current | State::Failed(_) | State::Available
                )
            {
                self.check(ctx);
            } else if !wait.is_zero() {
                ctx.request_repaint_after(wait);
            }
        }
        while let Some(event) = self.receiver.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match event {
                Event::Checked(release) => {
                    self.release = release;
                    if self.release.is_some() {
                        self.state = State::Available;
                        if matches!(mode, Mode::Auto | Mode::Download) {
                            self.download(ctx);
                        }
                    } else {
                        self.state = State::Current;
                        if let Some(s) = &self.session {
                            let _ = std::fs::write(&s.stamp, []);
                        }
                    }
                }
                Event::Progress(n) => self.state = State::Downloading(n),
                Event::Ready(staged) => self.state = State::Ready(staged),
                Event::Failed(error) => {
                    self.state = State::Failed(error);
                    self.next = Some(Instant::now() + Duration::from_secs(3600));
                }
            }
        }
    }

    pub fn take_close_settings(&mut self) -> bool {
        std::mem::take(&mut self.close_settings)
    }

    pub fn hint(&self) -> Option<String> {
        match self.state {
            State::Available => Some("↓ Update".into()),
            State::Downloading(n) => Some(format!("↓ {n}%")),
            State::Ready(_) => Some("↻ Restart".into()),
            State::Failed(_) if self.release.is_some() => Some("↓ Retry".into()),
            _ => None,
        }
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        grid: &Grid,
        chooser: bool,
        mode: Mode,
        pending: &mut std::collections::VecDeque<Request>,
        settings: &mut bool,
    ) -> Vec<Rect> {
        let mut consumed = Vec::new();
        let mut anchor = grid.rect.right_bottom() - vec2(8., 8.);
        let ready = matches!(self.state, State::Ready(_));
        let color = if ready {
            Color32::from_rgb(156, 217, 165)
        } else {
            Color32::from_rgb(147, 199, 255)
        };
        let mut clicked = false;
        if let Some(label) = self.hint() {
            let at = if chooser {
                Some(anchor - vec2(105., 28.))
            } else {
                self.position.map(|(x, y)| grid.pos(x, y))
            };
            if let Some(at) = at {
                let size = if chooser {
                    vec2(105., 26.)
                } else {
                    vec2(11. * grid.cell.x, grid.cell.y)
                };
                let area = Area::new("revide-update-button".into())
                    .order(Order::Foreground)
                    .fixed_pos(at)
                    .movable(false)
                    .show(ctx, |ui| {
                        ui.spacing_mut().button_padding = Vec2::ZERO;
                        ui.add_sized(
                            size,
                            Button::new(
                                RichText::new(label)
                                    .color(color)
                                    .size((size.x / 7.).min(14.))
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(36, 46, 61)),
                        )
                        .clicked()
                    });
                clicked = area.inner;
                if clicked {
                    self.open = !self.open;
                }
                consumed.push(area.response.rect);
                anchor = area.response.rect.right_top() - vec2(0., 8.);
            }
        }
        if !self.open {
            return consumed;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.open = false;
            return consumed;
        }
        let icon = self
            .icon
            .get_or_insert_with(|| crate::dialog::icon(ctx))
            .id();
        let card = Area::new("revide-update".into())
            .order(Order::Tooltip)
            .movable(false)
            .interactable(true)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                ui.visuals_mut().override_text_color = Some(Color32::from_rgb(224, 230, 240));
                Frame::popup(ui.style())
                    .fill(Color32::from_rgb(26, 31, 43))
                    .inner_margin(16)
                    .corner_radius(12)
                    .stroke(Stroke::new(1_f32, Color32::from_rgb(65, 75, 94)))
                    .show(ui, |ui| {
                        ui.set_width((ctx.screen_rect().width() - 48.).min(322.));
                        ui.horizontal(|ui| {
                            ui.image((icon, vec2(36., 36.)));
                            ui.vertical(|ui| {
                                ui.strong(match self.state {
                                    State::Available => "Update available",
                                    State::Ready(_) => "Ready to restart",
                                    State::Downloading(100) => "Verifying update…",
                                    State::Downloading(_) => "Downloading update",
                                    State::Failed(_) => "Update failed",
                                    State::Current => "Revide is up to date",
                                    _ => "Checking for updates…",
                                });
                                let mut version = format!("Revide {}", env!("CARGO_PKG_VERSION"));
                                if let Some(r) = &self.release {
                                    version.push_str(&format!(" → {}", r.version()));
                                }
                                ui.small(version);
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .button("⚙")
                                    .on_hover_text("Software Update settings")
                                    .clicked()
                                {
                                    self.general = true;
                                    *settings = true;
                                    self.open = false;
                                }
                            });
                        });
                        ui.add_space(10.);
                        if let Some(reason) = &self.blocked {
                            ui.label(reason);
                        }
                        if let State::Failed(e) = &self.state {
                            ui.label(e);
                        }
                        if let State::Downloading(n) = self.state {
                            ui.add(ProgressBar::new(n as f32 / 100.).show_percentage());
                        }
                        if ready {
                            ui.label(if mode == Mode::Auto {
                                "Revide will update when you quit."
                            } else {
                                "Restart when you’re ready to install."
                            });
                        }
                        if let Some(r) = &self.release {
                            ui.collapsing("What’s new", |ui| {
                                ScrollArea::vertical().max_height(156.).show(ui, |ui| {
                                    ui.label(r.notes());
                                });
                                ui.hyperlink_to(
                                    "Release notes",
                                    format!(
                                        "https://github.com/codersauce/red/releases/tag/v{}",
                                        r.version()
                                    ),
                                );
                            });
                        }
                        ui.add_space(8.);
                        ui.horizontal(|ui| {
                            if ui.button(if ready { "Later" } else { "Hide" }).clicked() {
                                self.open = false;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                self.actions(ui, ctx, pending, color);
                            });
                        });
                    });
            });
        consumed.push(card.response.rect);
        if !clicked && card.response.clicked_elsewhere() {
            self.open = false;
        }
        consumed
    }

    fn actions(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        pending: &mut std::collections::VecDeque<Request>,
        color: Color32,
    ) {
        match self.state {
            State::Available if self.session.as_ref().and_then(Session::root).is_none() => {
                ui.hyperlink_to(
                    "Update manually ↗",
                    "https://github.com/codersauce/red/releases/latest",
                );
            }
            State::Available if ui.button("Download").clicked() => self.download(ctx),
            State::Failed(_) if ui.button("Retry").clicked() => self.check(ctx),
            State::Ready(_)
                if ui
                    .add(
                        Button::new(RichText::new("Restart & Update").color(Color32::BLACK))
                            .fill(color),
                    )
                    .clicked() =>
            {
                if let Some(Err(error)) = self.session.as_ref().map(Session::can_restart) {
                    self.blocked = Some(error.to_string());
                    return;
                }
                self.open = false;
                self.blocked = None;
                pending.push_back(Request::Restart);
            }
            _ => {}
        }
    }

    pub fn finish(&mut self, mode: Mode) {
        if self.restart || mode == Mode::Auto {
            if let (Some(session), State::Ready(staged)) =
                (self.session.take(), std::mem::take(&mut self.state))
            {
                if let Err(err) = session.apply(staged, self.restart) {
                    rfd::MessageDialog::new()
                        .set_title("Revide update deferred")
                        .set_description(format!("{err:#}"))
                        .show();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_progress_never_opens_the_card() {
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let mut updates = Updates {
            receiver: Some(rx),
            ..Default::default()
        };
        assert_eq!(updates.hint(), None);
        tx.send(Event::Progress(46)).unwrap();
        updates.poll(&ctx, Mode::Download, false);
        assert_eq!(updates.hint().as_deref(), Some("↓ 46%"));
        assert!(!updates.open);
        request_check(&ctx);
        updates.poll(&ctx, Mode::Off, false);
        assert!(updates.open);
        assert!(matches!(updates.state, State::Downloading(46)));
    }
}
