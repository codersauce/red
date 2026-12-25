//! What Flare can see of the editor, and what of that the model is told.

use crate::{
    buffer::BufferId,
    command_palette,
    config::Config,
    editor::{terminal_windows::default_shell, Editor, FocusTarget},
    guide::sight::{Catalog, SeenWindow, Sight},
    plugin::Runtime,
    window::WindowId,
};

impl Editor {
    pub(super) fn refresh_guide_catalog(&mut self, runtime: &Runtime) {
        let commands = self.plugin_registry.registered_commands(runtime);
        let keys = &self.config.keys;
        #[cfg(feature = "helix")]
        let keys = if self.config.editing_model == crate::config::EditingModel::Helix {
            crate::editor::felix::native_keys()
        } else {
            keys
        };
        self.guide.catalog = Catalog::new(
            command_palette::entries_for_model(keys, &commands, self.config.editing_model),
            command_palette::shared_shortcut_entries(keys, &commands),
            self.config.terminal.prefix.clone(),
        );
    }

    /// Everything the assistant learns about the editor. No text from a buffer or a
    /// terminal, and no setting that is not named here.
    pub(super) fn guide_sight(&self) -> Sight {
        let windows = self.seen_windows();
        let is_shown = |name: &String| windows.iter().any(|window| window.name == *name);
        let hidden_terminals: Vec<_> = self
            .terminals
            .own_terminals()
            .map(|pane| pane.name())
            .filter(|name| !is_shown(name))
            .collect();
        let has_shell = self.terminals.own_terminals().any(|pane| pane.is_shell());
        let span = |start: fn(&SeenWindow) -> usize, end: fn(&SeenWindow) -> usize| {
            let first = windows.iter().map(start).min().unwrap_or(0);
            windows.iter().map(end).max().unwrap_or(0) - first
        };
        let in_terminal =
            self.active_live_terminal().is_some() && !self.panel_manager.has_focused_panel();
        Sight {
            width: span(|w| w.x, |w| w.x + w.width),
            height: span(|w| w.y, |w| w.y + w.height),
            mode: if in_terminal {
                "Terminal".to_string()
            } else {
                format!("{:?}", self.mode)
            },
            windows,
            hidden_terminals,
            shell: if has_shell {
                file_name(&default_shell())
            } else {
                String::new()
            },
            panels: self.seen_panels(),
            menu: if self.keyboard_shortcuts.is_some() {
                Some("the list of shortcuts (F1)")
            } else {
                self.current_dialog.as_ref().map(|_| "a menu or a dialog")
            },
            settings: harmless_settings(&self.config),
        }
    }

    fn seen_windows(&self) -> Vec<SeenWindow> {
        let panel_focused = self.panel_manager.has_focused_panel();
        let active = self.window_manager.active_stable_window_id();
        self.window_manager
            .windows()
            .into_iter()
            .filter_map(|window| {
                let buffer = self.buffer_manager.get(window.buffer_index)?;
                let (kind, name) = if buffer.terminal {
                    let pane = self.terminals.pane(buffer.id());
                    let own = pane.filter(|pane| pane.agent.is_none());
                    ("terminal", own.map(|pane| pane.name()).unwrap_or_default())
                } else if buffer.directory.is_some() {
                    ("directory", String::new())
                } else if let Some(path) = buffer.path() {
                    ("file", file_name(path))
                } else {
                    ("scratch", String::new())
                };
                Some(SeenWindow {
                    handle: window.id.0,
                    kind,
                    name,
                    x: window.position.x,
                    y: window.position.y,
                    width: window.size.0,
                    height: window.size.1,
                    focused: !panel_focused && Some(window.id) == active,
                    zoomed: self.zoomed_pane == Some(FocusTarget::Window(window.id)),
                    wrap: window.wrap,
                })
            })
            .collect()
    }

    /// The side panes: the name, the side and whether it has the focus.
    fn seen_panels(&self) -> Vec<(String, String, bool)> {
        let focused_panel = self.panel_manager.focused_panel_id();
        self.panel_manager
            .panel_placements(usize::from(self.size.0), usize::from(self.size.1))
            .into_iter()
            .filter_map(|placement| {
                let (side, _) = self.panel_manager.panel_layout(&placement.id)?;
                let focused = focused_panel == Some(placement.id.as_str());
                Some((placement.id, format!("{side:?}").to_lowercase(), focused))
            })
            .collect()
    }

    /// What the model is told of it. Some file names are secret already.
    pub(super) fn guide_told_sight(&self) -> Sight {
        let mut sight = self.guide_sight();
        for window in &mut sight.windows {
            if window.kind == "file" && self.is_secret_name(&window.name) {
                window.name.clear();
            }
        }
        sight
    }

    /// Follows the same setting as the agent's tools.
    fn is_secret_name(&self, name: &str) -> bool {
        !self.config.agent.allow_sensitive_paths
            && !name.is_empty()
            && crate::workspace_access::agent_context_path_is_sensitive(std::path::Path::new(name))
    }

    /// Red's own lines name files. For the model, not the secret names.
    pub(super) fn without_secret_names(&self, text: &str) -> String {
        const INSTEAD: &str = "a private file";
        let mut text = text.to_string();
        for file in self.buffer_manager.iter() {
            let name = file.name().rsplit('/').next().unwrap_or_default();
            if self.is_secret_name(name) {
                text = text.replace(name, INSTEAD);
            }
        }
        // A file that was closed or deleted.
        text.split_inclusive(' ')
            .map(|word| {
                let name = word.trim_matches(|c: char| " ,;:()“”\"".contains(c));
                if self.is_secret_name(name) {
                    word.replace(name, INSTEAD)
                } else {
                    word.to_string()
                }
            })
            .collect()
    }

    pub(super) fn shows_file(&self, window: WindowId) -> bool {
        let files = self.guide_file_windows(None);
        files.iter().any(|(id, _)| *id == window)
    }

    pub(super) fn buffer_in(&self, window: Option<u64>) -> Option<BufferId> {
        let window = self.window_manager.window(WindowId(window?))?;
        let buffer = self.buffer_manager.get(window.buffer_index)?;
        Some(buffer.id())
    }

    /// Windows that show files: the named one first, then the active one.
    pub(super) fn guide_file_windows(&self, named: Option<u64>) -> Vec<(WindowId, usize)> {
        let active = self.window_manager.active_stable_window_id();
        let mut files: Vec<(WindowId, usize)> = self
            .window_manager
            .windows()
            .into_iter()
            .filter(|window| {
                self.buffer_manager
                    .get(window.buffer_index)
                    .is_some_and(|buffer| !buffer.terminal && buffer.directory.is_none())
            })
            .map(|window| (window.id, window.buffer_index))
            .collect();
        // From a terminal, the window that the user came from is the likely one.
        let last = match &self.terminals.return_to {
            Some(FocusTarget::Window(id)) => Some(*id),
            _ => None,
        };
        files.sort_by_key(|(id, _)| (named != Some(id.0), Some(*id) != active, Some(*id) != last));
        files
    }

    pub(super) fn guide_window_name(&self, id: WindowId) -> String {
        self.seen_windows()
            .into_iter()
            .find(|window| window.handle == id.0)
            .map(|window| match window.kind {
                "file" => window.name,
                "terminal" if !window.name.is_empty() => window.name,
                kind => format!("the {kind}"),
            })
            .unwrap_or_default()
    }

    pub(super) fn shown_buffers(&self) -> Vec<(WindowId, BufferId)> {
        self.window_manager
            .windows()
            .into_iter()
            .filter_map(|window| {
                let buffer = self.buffer_manager.get(window.buffer_index)?;
                Some((window.id, buffer.id()))
            })
            .collect()
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Settings that cannot hold a secret. The others stay here.
fn harmless_settings(config: &Config) -> Vec<(&'static str, String)> {
    let on = |value: Option<bool>, default: bool| {
        if value.unwrap_or(default) {
            "on"
        } else {
            "off"
        }
        .to_string()
    };
    vec![
        ("theme", file_name(&config.theme)),
        (
            "editing_model",
            format!("{:?}", config.editing_model).to_lowercase(),
        ),
        ("wrap", on(config.wrap, true)),
        (
            "relative_line_numbers",
            on(config.relative_line_numbers, false),
        ),
        (
            "mouse_scroll_lines",
            config.mouse_scroll_lines.unwrap_or(3).to_string(),
        ),
        ("scrolloff", config.scrolloff.unwrap_or(0).to_string()),
        (
            "wrap_window_navigation",
            on(config.wrap_window_navigation, false),
        ),
        ("show_diagnostics", on(Some(config.show_diagnostics), true)),
        ("terminal.prefix", config.terminal.prefix.clone()),
        (
            "terminal.scrollback_lines",
            config.terminal.scrollback_lines.to_string(),
        ),
    ]
}
