//! The picture on the clipboard, for a draft to an agent.
//!
//! Reading, encoding and saving a large screenshot takes much longer than a frame,
//! so another thread does it while the editor goes on drawing. What the user types
//! in the meantime waits, so that it lands behind the picture, and Enter sends both.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::mpsc::{self, TryRecvError},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use crossterm::event::{Event, MouseEventKind};

use super::{
    super::{Action, Editor, KeyAction},
    PANEL,
};
use crate::{agent_images, plugin::panel::TextPanelNotice};

/// How long Red keeps pasted pictures.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// After this time the user gets to know what Red is waiting for.
const NOTICE_AFTER: Duration = Duration::from_millis(300);
/// After this time Red gives up. Another program has to deliver the picture, and
/// may never do so.
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(in crate::editor) struct PicturePaste {
    running: Option<Running>,
    /// What the user typed while a picture was read. It comes before new input.
    held: VecDeque<Event>,
    /// The next Ctrl-V is an ordinary key, because there was no picture.
    is_ordinary_key: bool,
}

struct Running {
    /// The key that asked for the picture.
    key: Event,
    file: mpsc::Receiver<anyhow::Result<Option<PathBuf>>>,
    in_dialog: bool,
    started: Instant,
    told: bool,
}

impl PicturePaste {
    /// Puts what was held in front of the events that were read later.
    pub(in crate::editor) fn release_into(&mut self, events: &mut VecDeque<Event>) {
        if self.running.is_none() && !self.held.is_empty() {
            self.held.append(events);
            std::mem::swap(&mut self.held, events);
        }
    }

    /// Holds back what the user does while a picture is read. Scrolling and
    /// resizing go on.
    pub(in crate::editor) fn hold(&mut self, event: &Event) -> bool {
        let waits = match event {
            Event::Key(_) | Event::Paste(_) => true,
            Event::Mouse(mouse) => matches!(
                mouse.kind,
                MouseEventKind::Down(_) | MouseEventKind::Up(_) | MouseEventKind::Drag(_)
            ),
            _ => false,
        };
        let holds = waits && self.running.is_some();
        if holds {
            self.held.push_back(event.clone());
        }
        holds
    }
}

impl Editor {
    /// Starts to read the picture. Nothing if this clipboard has none, so that the
    /// key keeps its usual meaning.
    pub(super) fn paste_from_clipboard(
        &mut self,
        key: &Event,
        directory: &Path,
    ) -> Option<KeyAction> {
        if std::mem::take(&mut self.picture_paste.is_ordinary_key) {
            return None;
        }
        let read = self.clipboard.image_reader()?;
        let directory = directory.to_path_buf();
        let images = self.panel_manager.images().files();
        let keep: Vec<_> = images.map(Path::to_path_buf).collect();
        let (sender, file) = mpsc::channel();
        std::thread::spawn(move || {
            let saved = read().and_then(|image| {
                let Some(image) = image else {
                    return Ok(None);
                };
                agent_images::remove_old(&directory, KEEP, &keep);
                agent_images::save_pasted(&directory, image.width, image.height, &image.rgba)
                    .map(Some)
            });
            // Nobody waits any more after `GIVE_UP_AFTER`.
            let _ = sender.send(saved);
        });
        self.picture_paste.running = Some(Running {
            key: key.clone(),
            file,
            in_dialog: self.current_dialog.is_some(),
            started: Instant::now(),
            told: false,
        });
        Some(KeyAction::Single(Action::Refresh))
    }

    /// Takes in the picture once it is saved. Returns whether to draw again.
    pub(in crate::editor) fn poll_picture_paste(&mut self) -> bool {
        let Some(paste) = &mut self.picture_paste.running else {
            return false;
        };
        let in_dialog = paste.in_dialog;
        let result = match paste.file.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(anyhow!("could not read the picture")),
            Err(TryRecvError::Empty) if paste.started.elapsed() >= GIVE_UP_AFTER => {
                Err(anyhow!("the clipboard did not deliver its picture"))
            }
            Err(TryRecvError::Empty) => {
                let tell = !paste.told && paste.started.elapsed() >= NOTICE_AFTER;
                if tell {
                    paste.told = true;
                    self.tell_about_paste(in_dialog, TextPanelNotice::info("Pasting the picture"));
                }
                return tell;
            }
        };
        let paste = self.picture_paste.running.take();
        match result {
            // The draft can be gone, if something closed its dialog.
            Ok(Some(file)) if in_dialog == self.current_dialog.is_some() => {
                self.attach_to_draft(file);
                if paste.is_some_and(|paste| paste.told) {
                    self.tell_about_paste(in_dialog, TextPanelNotice::info("Picture pasted"));
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                self.picture_paste.is_ordinary_key = true;
                let key = paste.map(|paste| paste.key);
                key.into_iter()
                    .for_each(|key| self.picture_paste.held.push_front(key));
            }
            Err(error) => {
                self.tell_about_paste(in_dialog, TextPanelNotice::failed(error.to_string()));
            }
        }
        true
    }

    fn tell_about_paste(&mut self, in_dialog: bool, notice: TextPanelNotice) {
        if in_dialog {
            // The message row stays visible below a dialog.
            self.clipboard_notice = Some(notice.text().to_string());
        } else {
            self.show_text_panel_notice(PANEL, notice);
        }
    }

    #[cfg(test)]
    pub(super) fn finish_picture_paste(&mut self) {
        while self.picture_paste.running.is_some() {
            self.poll_picture_paste();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
