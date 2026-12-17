//! Send native menu actions to the window that was key at dispatch time.
use crate::{
    bridge::Request,
    dialog::{self, Command},
};
use eframe::egui::{Context, ViewportCommand, ViewportId};
use muda::{
    accelerator::{Accelerator, Code, Modifiers},
    Menu, MenuEvent, MenuItem, PredefinedMenuItem as System, Submenu,
};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use red::editor::Action;
use std::collections::VecDeque;
use tokio::sync::mpsc;

pub struct MenuBar {
    _menu: Menu,
    close_project: MenuItem,
    events: mpsc::UnboundedReceiver<(MenuEvent, bool)>,
    clipboard_pending: bool,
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
        let shifted = |id: &str, title: &str, code| {
            MenuItem::with_id(
                id,
                title,
                true,
                Some(Accelerator::new(
                    Some(Modifiers::SUPER | Modifiers::SHIFT),
                    code,
                )),
            )
        };
        let app = Submenu::with_items(
            "Revide",
            true,
            &[
                &System::about(Some("About Revide"), None),
                &MenuItem::with_id("updates", "Check for Updates…", true, None),
                &System::separator(),
                &command("settings", "Settings…", Code::Comma),
                &shifted("settings-embedded", "Settings in Editor…", Code::Comma),
                &System::separator(),
                &System::hide(Some("Hide Revide")),
                &System::hide_others(None),
                &System::show_all(None),
                &System::separator(),
                &command("quit", "Quit Revide", Code::KeyQ),
            ],
        )?;
        let close_project = shifted("close-project", "Close Project", Code::KeyW);
        let file = Submenu::with_items(
            "File",
            true,
            &[
                &command("open", "Find Files…", Code::KeyO),
                &command("save", "Save", Code::KeyS),
                &MenuItem::with_id("save-all", "Save All", true, None),
                &System::separator(),
                &close_project,
                &command("close", "Close Window", Code::KeyW),
            ],
        )?;
        let edit = Submenu::with_items(
            "Edit",
            true,
            &[
                &command("undo", "Undo", Code::KeyZ),
                &shifted("redo", "Redo", Code::KeyZ),
                &System::separator(),
                &command("cut", "Cut", Code::KeyX),
                &command("copy", "Copy", Code::KeyC),
                &command("paste", "Paste", Code::KeyV),
                &System::separator(),
                &shifted("palette", "Command Palette…", Code::KeyP),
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
        let (tx, events) = mpsc::unbounded_channel();
        MenuEvent::set_event_handler(Some(move |event| {
            // The key window can change before the editor drains this queue.
            let settings_key = MainThreadMarker::new()
                .and_then(|mtm| NSApplication::sharedApplication(mtm).keyWindow())
                .is_some_and(|window| window.title().to_string() == dialog::TITLE);
            if tx.send((event, settings_key)).is_ok() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        }));
        Ok(Self {
            _menu: menu,
            close_project,
            events,
            clipboard_pending: false,
        })
    }

    pub fn enable_close_project(&self, enabled: bool) {
        if self.close_project.is_enabled() != enabled {
            self.close_project.set_enabled(enabled);
        }
    }

    pub fn pending(&self) -> bool {
        self.clipboard_pending || !self.events.is_empty()
    }

    pub fn drain(
        &mut self,
        ctx: &Context,
        pending: &mut VecDeque<Request>,
        editor_open: bool,
        modal: bool,
        cmd: &mut Command,
    ) {
        self.clipboard_pending = false;
        while let Ok((event, settings_key)) = self.events.try_recv() {
            // The native paste command produces egui input on the next pass.
            self.clipboard_pending |= event.id.0 == "paste";
            let settings = if modal {
                Some(ViewportId::ROOT)
            } else {
                settings_key.then(dialog::viewport_id)
            };
            dispatch(ctx, &event.id.0, settings, editor_open, pending, cmd);
        }
    }
}

fn dispatch(
    ctx: &Context,
    item: &str,
    settings: Option<ViewportId>,
    editor_open: bool,
    pending: &mut VecDeque<Request>,
    cmd: &mut Command,
) {
    match item {
        "updates" => crate::updates::request_check(ctx),
        "settings" => *cmd = Command::Open,
        "settings-embedded" => *cmd = Command::Embedded,
        "quit" if editor_open => pending.push_back(Action::Quit(false).into()),
        "quit" => ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close),
        _ if let Some(target) = settings => match item {
            "close" => *cmd = Command::Close,
            "save" => *cmd = Command::Save,
            "copy" => ctx.send_viewport_cmd_to(target, ViewportCommand::RequestCopy),
            "cut" => ctx.send_viewport_cmd_to(target, ViewportCommand::RequestCut),
            "paste" => ctx.send_viewport_cmd_to(target, ViewportCommand::RequestPaste),
            _ => {}
        },
        "close-project" if editor_open => pending.push_back(Request::CloseProject),
        "close" if !editor_open => {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close)
        }
        "paste" => ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaste),
        _ if editor_open => {
            let action = match item {
                "close" => Action::Quit(false),
                "open" => Action::FilePicker,
                "save" => Action::Save,
                "save-all" => Action::SaveAll,
                "undo" => Action::Undo,
                "redo" => Action::Redo,
                "cut" => Action::Delete,
                "copy" => Action::Yank,
                "palette" => Action::CommandPalette,
                _ => return,
            };
            pending.push_back(action.into());
        }
        _ => {}
    }
}

#[test]
fn save_and_close_follow_window_focus_but_quit_targets_red() {
    let ctx = Context::default();
    let mut pending = VecDeque::new();
    let mut command = Command::None;
    for window in [Some(dialog::viewport_id()), Some(ViewportId::ROOT)] {
        dispatch(&ctx, "save", window, true, &mut pending, &mut command);
        assert!(command == Command::Save);
        dispatch(&ctx, "close", window, true, &mut pending, &mut command);
        assert!(command == Command::Close);
        dispatch(&ctx, "undo", window, true, &mut pending, &mut command);
        assert!(pending.is_empty());
        dispatch(&ctx, "quit", window, true, &mut pending, &mut command);
        assert!(
            matches!(pending.pop_front(), Some(Request::Action(a)) if matches!(*a, Action::Quit(false)))
        );
    }
    dispatch(&ctx, "save", None, true, &mut pending, &mut command);
    assert!(matches!(pending.pop_front(), Some(Request::Action(a)) if matches!(*a, Action::Save)));
}

#[test]
fn settings_clipboard_actions_go_to_the_child_window() {
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    ctx.begin_pass(Default::default());
    let child = dialog::viewport_id();
    ctx.show_viewport_deferred(child, Default::default(), |_, _| {});
    let mut pending = VecDeque::new();
    let mut command = Command::None;
    for item in ["copy", "cut", "paste"] {
        dispatch(&ctx, item, Some(child), true, &mut pending, &mut command);
    }
    let output = ctx.end_pass();
    use ViewportCommand::{RequestCopy, RequestCut, RequestPaste};
    assert_eq!(
        output.viewport_output[&child].commands,
        [RequestCopy, RequestCut, RequestPaste]
    );
    assert!(pending.is_empty());
}
