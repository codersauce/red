//! Read-only preview for agent edits. Only the display changes. The editor's
//! focused buffer, viewport, jumplist, selection and prompt context stay put.
use super::*;
use crate::editing::LineHunk;
use std::ops::Range;

#[derive(Clone)]
pub(super) struct Target {
    pub id: BufferId,
    revision: u64,
    pub name: String,
    pub created: bool,
    pub saved: bool,
    pub lines: Vec<Range<usize>>,
    pub anchor: usize,
    pub added: usize,
    pub removed: usize,
}

#[derive(Default)]
pub(super) struct Follow {
    // Show the latest edit briefly, then return to the first source file.
    current: Option<Target>,
    primary: Option<Target>,
    start: Option<Instant>,
    pub frame: u8,
}

impl Follow {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Whether there is an edited file to show.
    pub fn has_file(&self) -> bool {
        self.current.is_some() || self.primary.is_some()
    }
    /// Shows the main edited file without repeating its animation.
    pub fn return_to_source(&mut self) {
        if let Some(primary) = self.primary.take() {
            self.current = Some(primary);
        }
        self.start = None;
        self.frame = 10;
    }
    fn record(&mut self, target: Target, now: Instant, reduce: bool) {
        if self
            .primary
            .as_ref()
            .is_none_or(|p| p.id == target.id || (supporting(&p.name) && !supporting(&target.name)))
        {
            self.primary = Some(target.clone());
        }
        self.current = Some(target);
        self.frame = if reduce { 10 } else { 0 };
        self.start = Some(now);
    }
    fn poll(&mut self, now: Instant, finished: bool) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        let elapsed = now.saturating_duration_since(start).as_millis();
        if elapsed >= 1100 && finished {
            self.start = None;
            self.frame = 10;
            self.current = self.primary.take();
            return true;
        }
        let frame = self.frame.max((elapsed / 55).min(10) as u8);
        let changed = frame != self.frame;
        self.frame = frame;
        changed
    }
}

fn supporting(name: &str) -> bool {
    let path = Path::new(name);
    let leaf = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    leaf.starts_with("readme")
        || leaf.starts_with("test_")
        || leaf.ends_with("_test.go")
        || matches!(
            leaf.as_str(),
            "cargo.toml" | "cargo.lock" | "package.json" | "package-lock.json" | "tests.rs"
        )
        || path.iter().any(|part| part == "tests" || part == "test")
}

impl Editor {
    pub(super) fn agent_edit_effect(
        &mut self,
        path: &Path,
        change: &agent_changes::FileChange,
        hunks: &[LineHunk],
    ) {
        let buffer = self.current_buffer();
        let name = path
            .strip_prefix(self.agent_manager.root().unwrap_or(Path::new("")))
            .unwrap_or(path);
        let target = Target {
            id: buffer.id(),
            revision: buffer.revision(),
            name: crate::agent_tools::presentation::label(&name.to_string_lossy(), 512),
            created: change.created,
            saved: change.saved,
            anchor: change.lines[0],
            lines: hunks
                .iter()
                .take(256)
                .map(|h| h.new_lines.clone())
                .collect(),
            added: change.added,
            removed: change.removed,
        };
        self.agent_watch.yield_to_edit();
        self.agent_follow
            .record(target, Instant::now(), self.config.agent.reduced_motion);
    }

    /// Never forward a preview click or wheel event to the file underneath.
    pub(super) fn handle_preview_mouse(&mut self, mouse: &MouseEvent) -> Option<KeyAction> {
        if self.agent_watch.is_showing() {
            return self.handle_watch_mouse(mouse);
        }
        let (window, target) = self.agent_preview()?;
        if !window.contains_position(mouse.column.into(), mouse.row.into()) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let file = self.buffer_manager[window.buffer_index].file.clone()?;
                let top = window.position.y + self.window_content_top(&window).max(1);
                let line = usize::from(mouse.row)
                    .checked_sub(top)
                    .and_then(|row| {
                        self.layout_for_window(&window)
                            .row(row)
                            .map(|segment| segment.line)
                    })
                    .unwrap_or(target.anchor);
                self.panel_manager.focus_editor();
                Some(KeyAction::Single(Action::OpenLocation(
                    plugin::PluginLocation {
                        path: file,
                        line,
                        column: 0,
                        column_encoding: plugin::LocationColumnEncoding::Utf8Byte,
                    },
                    plugin::OpenLocationTarget::Current,
                )))
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let count = self.buffer_manager[window.buffer_index].navigable_line_count();
                let step = self.config.mouse_scroll_lines.unwrap_or(3);
                let line = if mouse.kind == MouseEventKind::ScrollUp {
                    target.anchor.saturating_sub(step)
                } else {
                    target
                        .anchor
                        .saturating_add(step)
                        .min(count.saturating_sub(1))
                };
                if let Some(item) = self.agent_follow.current.as_mut() {
                    item.anchor = line;
                }
                self.agent_follow.start = None;
                self.agent_follow.frame = 10;
                Some(KeyAction::Single(Action::Refresh))
            }
            _ => None,
        }
    }

    pub(super) fn handle_follow_key(&mut self, key: KeyCode) -> bool {
        if key == KeyCode::Char('f') {
            self.toggle_agent_follow();
            return true;
        }
        if self.handle_watch_key(key) {
            return true;
        }
        let Some((preview, target)) = self.agent_preview() else {
            return false;
        };
        match key {
            KeyCode::Char('q') => {
                let prompt = format!("About {} at line {}: ", target.name, target.anchor + 1);
                self.load_agent_draft(&prompt);
            }
            KeyCode::Char('j' | 'k') => {
                let limit = self.buffer_manager[preview.buffer_index].last_navigable_line();
                let Some(item) = self.agent_follow.current.as_mut() else {
                    return false;
                };
                let mut starts = item.lines.iter().map(|line| line.start);
                let next = if key == KeyCode::Char('j') {
                    starts
                        .find(|&start| start > item.anchor)
                        .or_else(|| item.lines.first().map(|r| r.start))
                } else {
                    starts
                        .rev()
                        .find(|&start| start < item.anchor)
                        .or_else(|| item.lines.last().map(|r| r.start))
                };
                if let Some(next) = next {
                    item.anchor = next.min(limit);
                }
                self.agent_follow.start = None;
                self.agent_follow.frame = 10;
            }
            _ => return false,
        }
        true
    }

    /// Starts a question about what the preview shows, unless a draft is in the way.
    pub(super) fn load_agent_draft(&mut self, prompt: &str) {
        if !matches!(
            self.panel_manager
                .load_text_panel_draft("agent-conversation", prompt, None),
            Ok(plugin::panel::TextPanelReuseOutcome::Loaded)
        ) {
            self.set_quiet_message(Some(
                "Current draft kept. Clear it before asking about this.".into(),
            ));
        }
    }

    pub(super) fn sync_follow_label(&mut self) {
        let label = if self.config.agent.follow_tool_calls {
            "Detach"
        } else {
            "Follow"
        };
        self.panel_manager
            .set_header_action_label("agent-conversation", "agent_follow", label);
    }

    pub(super) fn toggle_agent_follow(&mut self) {
        self.config.agent.follow_tool_calls = !self.config.agent.follow_tool_calls;
        self.sync_follow_label();
        self.set_quiet_message(Some(
            if self.config.agent.follow_tool_calls {
                "Following the agent · Alt-f to detach"
            } else {
                "Follow off · Agent continues in the background"
            }
            .to_owned(),
        ));
    }

    pub(super) fn poll_agent_preview(&mut self) -> bool {
        self.agent_follow
            .poll(Instant::now(), !self.agent_manager.has_active_sessions())
            && self.agent_preview().is_some()
    }

    /// Whether the user watches the agent, so Follow may use the windows.
    pub(super) fn is_following_agent(&self) -> bool {
        self.config.agent.follow_tool_calls
            && self.panel_manager.focused_panel_id() == Some("agent-conversation")
            && self.current_dialog.is_none()
            && !self.workspace_manager.is_active()
    }

    /// The window Follow may borrow: the active one, or else the largest with a file. It
    /// never covers a terminal.
    pub(super) fn agent_preview_window(&self) -> Option<crate::window::Window> {
        if !self.is_following_agent() {
            return None;
        }
        let fits = |w: &&crate::window::Window| {
            self.window_manager.is_presented(w.id)
                && w.inner_width() >= 25
                && w.inner_height() >= 4
                && self.window_terminal(w).is_none()
        };
        let active = self.window_manager.active_window().filter(fits);
        active
            .or_else(|| {
                let windows = self.window_manager.windows().into_iter();
                windows.filter(fits).max_by_key(|w| w.size.0 * w.size.1)
            })
            .cloned()
    }

    pub(super) fn agent_preview(&self) -> Option<(crate::window::Window, &Target)> {
        if self.agent_watch.is_showing() {
            return None;
        }
        let mut w = self.agent_preview_window()?;
        let target = self.agent_follow.current.as_ref()?;
        let index = self
            .buffer_manager
            .iter()
            .position(|b| b.id() == target.id && b.revision() == target.revision)?;
        w.buffer_index = index;
        w.active = false;
        w.cx = 0;
        w.vleft = 0;
        w.skipcol = 0;
        w.wrap = false;
        w.vtop = target
            .anchor
            .saturating_sub(self.window_content_height(&w) / 3);
        w.cy = target.anchor - w.vtop;
        Some((w, target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: u64, name: &str) -> Target {
        Target {
            id: BufferId::from_test_id(id),
            revision: 1,
            name: name.into(),
            created: true,
            saved: true,
            lines: vec![0..2, 4..6],
            anchor: 0,
            added: 4,
            removed: 0,
        }
    }

    #[test]
    fn source_returns_after_test_and_readme_without_stepping_the_tool_queue() {
        let now = Instant::now();
        let mut follow = Follow::default();
        for (i, name) in ["Cargo.toml", "src/main.rs", "tests/cli.rs", "README.md"]
            .iter()
            .enumerate()
        {
            follow.record(target(i as u64 + 1, name), now, false);
        }
        assert!(follow.poll(now + Duration::from_millis(60), false));
        assert_eq!(follow.frame, 1);
        assert_eq!(follow.current.as_ref().unwrap().name, "README.md");
        assert!(follow.poll(now + Duration::from_secs(2), true));
        assert_eq!(follow.current.unwrap().name, "src/main.rs");
    }

    #[test]
    fn reduced_motion_starts_on_the_static_frame() {
        let mut follow = Follow::default();
        let now = Instant::now();
        follow.record(target(1, "src/a.rs"), now, true);
        assert_eq!(follow.frame, 10);
        assert!(!follow.poll(now + Duration::from_millis(300), false));
    }
}
