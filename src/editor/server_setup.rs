//! A missing optional server has a remedy on the focused document, without
//! taking focus or creating an acknowledgment obligation in every workspace.

use super::*;
use crate::notification::{AttentionPolicy, NoticeLifetime};

#[derive(Default)]
pub(super) struct Hints {
    routes: HashMap<String, Hint>,
    hit: Option<(NotificationId, BufferId, std::ops::Range<usize>)>,
}

struct Hint {
    id: NotificationId,
    language: String,
    found: bool,
    hidden: bool,
}

impl Hints {
    pub(super) fn clear_hit(&mut self) {
        self.hit = None;
    }

    pub(super) fn forget(&mut self, client_key: &str) {
        self.routes.remove(client_key);
    }

    pub(super) fn contains(&self, id: NotificationId) -> bool {
        self.routes.values().any(|hint| hint.id == id)
    }
}

impl Editor {
    pub(super) fn offer_server_hint(&mut self, key: &str, details: &str) -> bool {
        let Some((language, found)) = crate::language_tools::setup_hint(&self.config, key) else {
            return false;
        };
        let summary = format!(
            ":LspSetup {language} · {}",
            if found {
                "Language server found outside PATH"
            } else {
                "Language server missing"
            }
        );
        let mut notice = Notice::new(NotificationSource::Editor, Severity::Info, summary)
            .with_key(format!("lsp:{key}"))
            .with_details(details)
            .with_attention(AttentionPolicy::Quiet);
        // Only our document-specific link belongs on the message row.
        notice.lifetime = NoticeLifetime::Transient(Duration::ZERO);
        let Ok(id) = self.publish_notification(notice) else {
            return false;
        };
        // Retention follows the bounded message history.
        self.server_setup
            .routes
            .retain(|_, hint| self.notifications.get(hint.id).is_some());
        self.server_setup.routes.insert(
            key.to_owned(),
            Hint {
                id,
                language,
                found,
                hidden: false,
            },
        );
        true
    }

    fn current_server_hint(&self) -> Option<&Hint> {
        if self.server_setup.routes.is_empty() || !self.config.lsp.enabled {
            return None;
        }
        let key = self
            .lsp
            .failed_server_for_file(self.current_buffer().file.as_deref()?)?;
        self.server_setup.routes.get(key).filter(|hint| {
            self.notifications
                .get(hint.id)
                .is_some_and(|record| !record.is_dismissed())
        })
    }

    pub(super) fn server_setup_language(&self) -> Option<String> {
        self.current_server_hint()
            .map(|hint| hint.language.clone())
            .or_else(|| self.current_language_id())
    }

    pub(super) fn dismiss_server_setup(&mut self) {
        if let Some(file) = self.current_buffer().file.as_deref() {
            if let Some(key) = self.lsp.failed_server_for_file(file) {
                if let Some(hint) = self.server_setup.routes.get_mut(key) {
                    hint.hidden = true;
                }
            }
        }
        self.server_setup.clear_hit();
    }

    fn visible_server_hint(&self) -> Option<&Hint> {
        if self.has_term()
            || self.current_dialog.is_some()
            || self.workspace_manager.is_active()
            || self.panel_manager.has_focused_panel()
        {
            return None;
        }
        self.current_server_hint().filter(|hint| !hint.hidden)
    }

    pub(super) fn draw_server_setup(
        &mut self,
        buffer: &mut RenderBuffer,
        width: usize,
        row: usize,
    ) {
        let Some(hint) = self.visible_server_hint() else {
            return;
        };
        let (description, button) = if hint.found {
            ("found", "[Enable]")
        } else {
            ("missing", "[Set up]")
        };
        let mut prefix = format!(
            "{} server {} · ",
            hint.language.to_ascii_uppercase(),
            description
        );
        let mut suffix = " · :LspSetup";
        let button_width = display_width(button);
        if width < button_width {
            return;
        }
        if width < display_width(&prefix) + button_width + display_width(suffix) {
            prefix.clear();
        }
        if width < button_width + display_width(suffix) {
            suffix = "";
        }
        let x = display_width(&prefix);
        let mut link = self
            .theme
            .get_style("markup.underline.link.markdown")
            .unwrap_or_else(|| self.theme.style.clone());
        link.bg = self.theme.style.bg;
        link.underline = true;
        buffer.set_text(0, row, &prefix, &self.theme.style);
        buffer.set_text(x, row, button, &link);
        buffer.set_text(x + button_width, row, suffix, &self.theme.style);
        self.server_setup.hit = Some((hint.id, self.current_buffer().id(), x..x + button_width));
    }

    pub(super) fn server_setup_click(&self, event: &Event) -> Option<KeyAction> {
        let Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            row,
            column,
            ..
        }) = event
        else {
            return None;
        };
        let (id, buffer, columns) = self.server_setup.hit.as_ref()?;
        if *row != self.size.1.saturating_sub(1)
            || !columns.contains(&usize::from(*column))
            || *buffer != self.current_buffer().id()
        {
            return None;
        }
        let hint = self.visible_server_hint()?;
        (hint.id == *id).then(|| {
            KeyAction::Single(Action::PluginManagerSelect(format!(
                "setup:{}",
                hint.language
            )))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(editor: &mut Editor) -> String {
        let mut frame = RenderBuffer::new(
            editor.size.0 as usize,
            editor.size.1 as usize,
            &Style::default(),
        );
        editor.draw_commandline(&mut frame);
        frame.cells[(frame.height - 1) * frame.width..]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[tokio::test]
    async fn missing_server_hint_is_quiet_clickable_and_document_scoped() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("main.k1").display().to_string();
        let mut config = Config::default();
        config.package_language_ids.insert("k1".into());
        config.languages.insert(
            "k1".into(),
            toml::from_str("extensions=['k1']\n[lsp]\ncommand='red-test-absent-k1lsp'").unwrap(),
        );
        config.lsp.servers.insert(
            "k1".into(),
            toml::from_str(
                "command='red-test-absent-k1lsp'\nfile_extensions=['k1']\nlanguage_id='k1'",
            )
            .unwrap(),
        );
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            80,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(Some(file.clone()), String::new())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor.lsp.did_open(&file, "").await.unwrap();
        let key = editor
            .lsp
            .failed_server_for_file(&file)
            .unwrap()
            .to_string();
        editor.report_lsp_startup_failure(&key, "missing executable");
        assert!(editor.current_dialog.is_none());
        assert_eq!(
            editor
                .notifications
                .inbox_counts(Instant::now())
                .needs_acknowledgment,
            0
        );
        assert_eq!(
            line(&mut editor),
            "K1 server missing · [Set up] · :LspSetup"
        );
        // Exercise the candidate row without depending on a developer toolchain.
        editor.server_setup.routes.get_mut(&key).unwrap().found = true;
        assert_eq!(line(&mut editor), "K1 server found · [Enable] · :LspSetup");
        let click = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            row: 23,
            column: 20,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            editor.handle_event(&click).unwrap(),
            Some(KeyAction::Single(Action::PluginManagerSelect(
                "setup:k1".into()
            )))
        );
        editor.current_buffer_mut().file = Some("other/main.k1".into());
        assert!(editor.server_setup_click(&click).is_none());
        assert!(line(&mut editor).is_empty());
        editor.current_buffer_mut().file = Some(file);
        editor.size.0 = 15;
        assert_eq!(line(&mut editor), "[Enable]");
        editor.set_routine_error(Some("Save failed".into()));
        assert!(line(&mut editor).contains("Save failed"));
        assert!(editor.server_setup.hit.is_none());
        editor.set_legacy_message(None);
        editor.dismiss_server_setup();
        assert!(line(&mut editor).is_empty());
        editor.report_lsp_startup_failure(&key, "retry failed");
        assert_eq!(line(&mut editor), "[Set up]");
        editor.resolve_issue(&NotificationSource::Editor, &format!("lsp:{key}"));
        assert!(line(&mut editor).is_empty());
    }
}
