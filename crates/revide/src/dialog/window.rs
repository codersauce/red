//! Deferred viewports repaint independently, so replaying a sample need not
//! redraw the editor. Keep only the dialog state in the shared callback.
use super::*;
use std::sync::{Arc, Mutex};

pub const TITLE: &str = "Revide Settings";
pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("revide-settings-window")
}

struct State {
    dialog: Dialog,
    source: Source,
    active: Settings,
    command: Command,
    closed: bool,
    quit_after_close: bool,
}

pub struct SettingsWindow(Arc<Mutex<State>>);

impl SettingsWindow {
    pub fn new(
        ctx: &Context,
        source: &Source,
        active: &Settings,
        dark: bool,
        page: Page,
    ) -> anyhow::Result<Self> {
        Ok(Self(Arc::new(Mutex::new(State {
            dialog: Dialog::open(ctx, source, dark, page)?,
            source: source.clone(),
            active: active.clone(),
            command: Command::None,
            closed: false,
            quit_after_close: false,
        }))))
    }

    #[cfg(test)]
    pub(super) fn inspect<T>(&self, f: impl FnOnce(&Dialog) -> T) -> T {
        f(&self.0.lock().unwrap().dialog)
    }

    pub fn embedded(&self) -> bool {
        self.0.lock().unwrap().dialog.embedded
    }
    pub fn closed(&self) -> bool {
        self.0.lock().unwrap().closed
    }
    pub fn quit_after_close(&self) -> bool {
        self.0.lock().unwrap().quit_after_close
    }

    pub fn external_change(&self, ctx: &Context, active: &Settings, fonts_changed: bool) {
        let mut state = self.0.lock().unwrap();
        let State { dialog, source, .. } = &mut *state;
        dialog.external_change(source, fonts_changed);
        state.active = active.clone();
        if !state.dialog.embedded {
            ctx.request_repaint_of(viewport_id());
        }
    }

    pub fn present(&self, ctx: &Context, embedded: bool) {
        let mut state = self.0.lock().unwrap();
        state.dialog.embedded = embedded || ctx.embed_viewports();
        let id = if state.dialog.embedded {
            ViewportId::ROOT
        } else {
            viewport_id()
        };
        ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
    }

    /// Resolve a dirty settings draft before submitting the normal editor quit.
    pub fn intercept_quit(&self, ctx: &Context) -> bool {
        let mut state = self.0.lock().unwrap();
        if !state.dialog.dirty() {
            return false;
        }
        state.quit_after_close = true;
        state.dialog.confirm = true;
        let embedded = state.dialog.embedded;
        drop(state);
        self.present(ctx, embedded);
        true
    }

    pub fn show(&self, ctx: &Context, cmd: Command, fonts_changed: bool) {
        let mut state = self.0.lock().unwrap();
        if matches!(cmd, Command::Close | Command::Save) {
            state.command = cmd;
        }
        if state.dialog.embedded {
            state.draw(ctx, fonts_changed);
            return;
        }
        if state.command != Command::None {
            ctx.request_repaint_of(viewport_id());
        }
        drop(state);
        let window = self.0.clone();
        let builder = ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([752., 604.])
            .with_min_inner_size([650., 440.]);
        #[cfg(target_os = "macos")]
        let builder = builder
            .with_fullsize_content_view(true)
            .with_title_shown(false)
            .with_titlebar_shown(false);
        ctx.show_viewport_deferred(viewport_id(), builder, move |ctx, _| {
            let mut state = window.lock().unwrap();
            if !state.dialog.embedded && !state.closed {
                state.draw(ctx, false);
            }
        });
    }
}
impl State {
    fn draw(&mut self, ctx: &Context, fonts_changed: bool) {
        let mut cmd = std::mem::take(&mut self.command);
        if !self.dialog.embedded && ctx.input(|i| i.viewport().close_requested()) {
            cmd = Command::Close;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        self.closed = self
            .dialog
            .show(ctx, &self.source, &self.active, cmd, fonts_changed);
        if self.closed {
            ctx.request_repaint_of(ViewportId::ROOT);
        } else if !self.dialog.confirm {
            self.quit_after_close = false;
        }
    }
}
