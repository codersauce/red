//! The native menu forwards commands to the same queue as window input.
use crate::bridge::Request;
use eframe::egui::{Context, ViewportCommand};
use muda::{
    accelerator::{Accelerator, Code, Modifiers},
    Menu, MenuEvent, MenuItem, PredefinedMenuItem as System, Submenu,
};
use red::editor::Action;
use std::{collections::VecDeque, sync::mpsc};

pub struct MenuBar {
    _menu: Menu,
    events: mpsc::Receiver<MenuEvent>,
}

impl MenuBar {
    pub fn install(ctx: Context) -> muda::Result<Self> {
        let command = |id: &str, title: &str, code| {
            MenuItem::with_id(
                id,
                title,
                true,
                Some(Accelerator::new(Some(Modifiers::SUPER), code)),
            )
        };
        let app = Submenu::with_items(
            "Revide",
            true,
            &[
                &System::about(Some("About Revide"), None),
                &System::separator(),
                &System::hide(Some("Hide Revide")),
                &System::hide_others(None),
                &System::show_all(None),
                &System::separator(),
                &command("quit", "Quit Revide", Code::KeyQ),
            ],
        )?;
        let file = Submenu::with_items(
            "File",
            true,
            &[
                &command("open", "Find Files…", Code::KeyO),
                &command("save", "Save", Code::KeyS),
                &MenuItem::with_id("save-all", "Save All", true, None),
                &System::separator(),
                &command("close", "Close Window", Code::KeyW),
            ],
        )?;
        let edit = Submenu::with_items(
            "Edit",
            true,
            &[
                &command("undo", "Undo", Code::KeyZ),
                &MenuItem::with_id(
                    "redo",
                    "Redo",
                    true,
                    Some(Accelerator::new(
                        Some(Modifiers::SUPER | Modifiers::SHIFT),
                        Code::KeyZ,
                    )),
                ),
                &System::separator(),
                &command("cut", "Cut", Code::KeyX),
                &command("copy", "Copy", Code::KeyC),
                &command("paste", "Paste", Code::KeyV),
                &System::separator(),
                &MenuItem::with_id(
                    "palette",
                    "Command Palette…",
                    true,
                    Some(Accelerator::new(
                        Some(Modifiers::SUPER | Modifiers::SHIFT),
                        Code::KeyP,
                    )),
                ),
            ],
        )?;
        let window = Submenu::with_items(
            "Window",
            true,
            &[&System::minimize(None), &System::fullscreen(None)],
        )?;
        let menu = Menu::with_items(&[&app, &file, &edit, &window])?;
        menu.init_for_nsapp();
        window.set_as_windows_menu_for_nsapp();
        let (tx, events) = mpsc::channel();
        MenuEvent::set_event_handler(Some(move |event| {
            if tx.send(event).is_ok() {
                ctx.request_repaint();
            }
        }));
        Ok(Self {
            _menu: menu,
            events,
        })
    }

    pub fn drain(&self, ctx: &Context, pending: &mut VecDeque<Request>, editor_open: bool) {
        for event in self.events.try_iter() {
            let action = match event.id.0.as_str() {
                "close" | "quit" if !editor_open => {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    continue;
                }
                "close" | "quit" => Action::Quit(false),
                "open" => Action::FilePicker,
                "save" => Action::Save,
                "save-all" => Action::SaveAll,
                "undo" => Action::Undo,
                "redo" => Action::Redo,
                "cut" => Action::Delete,
                "copy" => Action::Yank,
                "paste" => {
                    ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
                    continue;
                }
                "palette" => Action::CommandPalette,
                _ => continue,
            };
            if editor_open {
                pending.push_back(action.into());
            }
        }
    }
}
