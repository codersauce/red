//! Connects the guide layer to the editor.
//!
//! The layer turns keys into wishes, and the assistant turns its answer into steps.
//! Both end up here, in [`Editor::service_guide`], which runs between two inputs and
//! is the only place where the guide changes the editor. It uses red's own commands
//! from the Alt-x table, never simulated keys.

mod commands;
mod consent;
mod drawing;
mod keys;
mod late;
mod motion;
mod places;
mod requests;
mod sight;
mod undo;

use consent::Consent;
use drawing::Pointer;
use keys::Keys;
use late::{Late, Search};
use motion::Motion;
use places::Places;
use requests::{Request, Session};
use undo::Undo;

use crate::{
    editor::{render_buffer::RenderBuffer, Editor},
    guide::sight::Catalog,
    log,
    plugin::Runtime,
    ui::guide::{Fact, GuideKey, GuideLayer, Phase},
};

const CLOSE: &str = "window.close";
const CLOSE_OTHERS: &str = "window.only";

#[derive(Default)]
pub(super) struct GuideState {
    layer: GuideLayer,
    open: bool,
    keys: Keys,
    session: Session,
    catalog: Catalog,
    request: Request,
    consent: Consent,
    search: Option<Search>,
    places: Places,
    late: Option<Late>,
    quit: bool,
    arrows: Vec<Pointer>,
    motion: Motion,
    undo: Undo,
    dirty: bool,
}

impl Editor {
    /// Does what the layer and the assistant asked for since the last call.
    pub(super) async fn service_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if !self.guide.open
            && self.guide.session.voice.is_none()
            && !self.guide.dirty
            && !self.guide_is_moving()
        {
            return Ok(());
        }
        // Boxed: this future would otherwise enlarge the main loop's.
        if let Err(error) = Box::pin(self.service_guide_now(buffer, runtime)).await {
            // An error here would end the editor, and the user's work with it.
            log!("guide: {error:#}");
            self.stop_guide();
            self.guide.layer.exchange.phase = Phase::Failed(format!("{error:#}"));
            self.guide.dirty = true;
        }
        Ok(())
    }

    /// Whether a command that the user agreed to ended the editor.
    pub(super) fn guide_quits(&mut self) -> bool {
        std::mem::take(&mut self.guide.quit)
    }

    async fn service_guide_now(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.keep_guide_voice(runtime);
        self.watch_guide_keys();
        while let Some(wish) = self.guide.keys.wishes.pop_front() {
            self.guide.dirty = true;
            match wish {
                GuideKey::Submit(question) => self.ask_guide(question, runtime),
                GuideKey::Undo => self.undo_by_key(buffer, runtime).await?,
                GuideKey::Offer(index) => self.take_offer(index, buffer, runtime).await?,
                GuideKey::HandOver => self.hand_guide_over(buffer, runtime).await?,
                GuideKey::Taken | GuideKey::Close | GuideKey::Stop => {}
            }
        }
        self.hear_guide(buffer, runtime).await?;
        self.continue_guide(buffer, runtime).await?;
        self.ask_for_guide(buffer)?;
        self.paint_guide_when_due(buffer)
    }
}

fn done(text: impl Into<String>) -> Fact {
    Fact {
        done: true,
        ..refused(text)
    }
}

fn refused(text: impl Into<String>) -> Fact {
    Fact {
        text: text.into(),
        ..Fact::default()
    }
}

#[cfg(all(test, unix, feature = "terminal"))]
mod tests;
