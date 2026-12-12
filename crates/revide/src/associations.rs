//! File handlers are OS preferences. Only an explicit button press can
//! request a change. Always display the OS's answer after a request.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use eframe::egui::Context;
use std::sync::mpsc::{self, Receiver};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Plain,
    #[cfg(target_os = "macos")]
    OtherText,
}
impl Kind {
    pub const ALL: &'static [Self] = &[
        Self::Plain,
        #[cfg(target_os = "macos")]
        Self::OtherText,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "Plain text (.txt)",
            #[cfg(target_os = "macos")]
            Self::OtherText => "Text fallback",
        }
    }

    fn status(self) -> anyhow::Result<Status> {
        #[cfg(target_os = "macos")]
        {
            macos::status(self)
        }
        #[cfg(windows)]
        {
            windows::status()
        }
        #[cfg(target_os = "linux")]
        {
            linux::status()
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        anyhow::bail!("Manage file types in your desktop settings.")
    }

    fn request(self, complete: impl Fn(anyhow::Result<()>) + Send + Sync + 'static) {
        #[cfg(target_os = "macos")]
        macos::set_default(self, complete);
        #[cfg(windows)]
        windows::set_default(complete);
        #[cfg(target_os = "linux")]
        linux::set_default(complete);
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        complete(Err(anyhow::anyhow!(
            "Manage file types in your desktop settings."
        )));
    }
}

pub struct Status {
    pub current: Option<String>,
    pub ours: bool,
}

type Results = Vec<(Kind, anyhow::Result<Status>)>;

#[derive(Default)]
pub struct Defaults {
    states: Results,
    pending: Option<Receiver<Results>>,
    changing: Option<(Kind, Receiver<anyhow::Result<()>>)>,
    pub message: Option<String>,
    focused: bool,
}

impl Defaults {
    pub fn status(&self, kind: Kind) -> Option<&anyhow::Result<Status>> {
        self.states
            .iter()
            .find_map(|(k, s)| (*k == kind).then_some(s))
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.changing.is_some()
    }
    pub fn refresh(&mut self, ctx: &Context) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let id = ctx.viewport_id();
        let ctx = ctx.clone();
        let fetch = move || {
            let result = Kind::ALL.iter().map(|k| (*k, k.status())).collect();
            let _ = tx.send(result);
            ctx.request_repaint_of(id);
        };
        #[cfg(target_os = "macos")]
        fetch();
        #[cfg(not(target_os = "macos"))]
        std::thread::spawn(fetch);
    }
    pub fn poll(&mut self, ctx: &Context) {
        let focused = ctx.input(|i| i.focused);
        let activated = focused && !self.focused;
        self.focused = focused;
        if let Some((kind, rx)) = &self.changing {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.message = if cfg!(windows) {
                        Some("Choose Revide for .txt files in Default Apps.".into())
                    } else {
                        None
                    };
                }
                Ok(Err(err)) => self.message = Some(format!("{} · {err:#}", kind.label())),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.message = Some("The system did not finish changing the default.".into())
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
            self.changing = None;
            self.refresh(ctx);
        } else if (activated || self.states.is_empty()) && self.pending.is_none() {
            self.refresh(ctx);
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(status) => {
                    self.states = status;
                    if self
                        .states
                        .iter()
                        .all(|(_, r)| r.as_ref().is_ok_and(|s| s.ours))
                    {
                        self.message = None;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.states = Kind::ALL
                        .iter()
                        .map(|k| (*k, Err(anyhow::anyhow!("Cannot read system defaults."))))
                        .collect();
                }
            }
            self.pending = None;
        }
    }
    pub fn apply(&mut self, ctx: &Context, kind: Kind) {
        if self.busy() {
            return;
        }
        self.message = None;
        let (tx, rx) = mpsc::channel();
        self.changing = Some((kind, rx));
        let id = ctx.viewport_id();
        let ctx = ctx.clone();
        kind.request(move |result| {
            let _ = tx.send(result);
            ctx.request_repaint_of(id);
        });
    }
}
