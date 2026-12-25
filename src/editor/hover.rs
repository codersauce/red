//! Keep hover replies tied to their originating view and turn client-side
//! navigation commands into the same location opens used by other surfaces.
use super::*;
use crate::ui::{HoverAction, HoverFocus};

#[derive(PartialEq)]
pub(super) struct Origin {
    buffer: BufferId,
    revision: u64,
    window: WindowId,
    position: LspPosition,
    file: Option<String>,
}

pub(super) struct Pending {
    pub(super) id: i64,
    origin: Origin,
    focus: bool,
}

impl Editor {
    fn hover_origin(&self) -> Origin {
        let buffer = self.current_buffer();
        Origin {
            buffer: buffer.id(),
            revision: buffer.revision(),
            window: self.window().id,
            position: self.cursor_lsp_position(),
            file: buffer.file.clone(),
        }
    }

    pub(super) fn track_hover(&mut self, id: i64) {
        self.pending_hover = Some(Pending {
            id,
            origin: self.hover_origin(),
            focus: false,
        });
    }

    pub(super) async fn request_hover(&mut self) -> anyhow::Result<()> {
        if let Some(hover) = self.current_dialog.as_mut().and_then(|d| d.lsp_hover()) {
            if !hover.needs_type_definition() {
                hover.focus();
                return Ok(());
            }
            return self.focus_hover_with_types().await;
        }
        let origin = self.hover_origin();
        if let Some(pending) = self.pending_hover.as_mut().filter(|p| p.origin == origin) {
            pending.focus = true;
            return Ok(());
        }
        if let Some(file) = &origin.file {
            self.ensure_current_buffer_lsp_opened().await?;
            let id = self
                .lsp
                .hover(file, origin.position.character, origin.position.line)
                .await?;
            self.track_hover(id);
        }
        Ok(())
    }

    pub(super) fn wants_hover(&self, id: i64) -> bool {
        self.pending_hover
            .as_ref()
            .is_some_and(|pending| pending.id == id && pending.origin == self.hover_origin())
    }

    pub(super) fn hover_action(&mut self, response: &ResponseMessage) -> Option<Action> {
        let pending = self.pending_hover.take_if(|p| p.id == response.id)?;
        if pending.origin != self.hover_origin()
            || self.current_dialog.is_some()
            || response
                .request
                .as_ref()
                .and_then(|r| r.source.as_ref())
                .is_some_and(|source| !self.lsp.request_source_is_current(source))
        {
            return None;
        }
        let value = match &response.result {
            Value::Array(values) => values.first()?,
            value => value,
        };
        let hover = serde_json::from_value::<LspHover>(value.clone()).ok()?;
        let (text, format, groups) = hover_document(hover)?;

        let popup = HoverInfo::for_view(
            self.anchored_view(),
            self.language_registry(),
            text,
            format,
            actions(groups),
            Some(HoverFocus::Preview),
        );
        self.current_dialog = Some(Box::new(popup));
        // A second K can arrive before the hover reply. Use the same focus
        // path as a second K on the already visible preview.
        Some(if pending.focus {
            Action::Hover
        } else {
            Action::ShowDialog
        })
    }

    async fn focus_hover_with_types(&mut self) -> anyhow::Result<()> {
        let origin = self.hover_origin();
        let request = match &origin.file {
            Some(file) => self.lsp.type_definition(file, origin.position).await,
            None => Ok(None),
        };
        let Some(hover) = self.current_dialog.as_mut().and_then(|d| d.lsp_hover()) else {
            return Ok(());
        };
        match request {
            Ok(Some(id)) => {
                hover.loading_types(id);
                self.pending_hover_type = Some((id, origin));
            }
            Ok(None) => hover.focus(),
            Err(error) => {
                hover.focus();
                self.set_routine_warning(Some(format!("Type lookup failed: {error}")));
            }
        }
        Ok(())
    }

    pub(super) fn hover_type_response(&mut self, msg: &InboundMessage) -> Option<Action> {
        let (id, result) = match msg {
            InboundMessage::Message(response) => (response.id, Ok(response)),
            InboundMessage::Error(error) => (error.id?, Err(error.message.clone())),
            InboundMessage::RequestError { id, error } => (*id, Err(error.to_string())),
            _ => return None,
        };
        let (_, origin) = self
            .pending_hover_type
            .take_if(|(pending, _)| *pending == id)?;
        let current = origin == self.hover_origin();
        let mut warning = None;
        let targets = match result {
            Ok(response)
                if current
                    && response
                        .request
                        .as_ref()
                        .and_then(|r| r.source.as_ref())
                        .is_none_or(|source| self.lsp.request_source_is_current(source)) =>
            {
                type_targets(&response.result)
            }
            Err(error) if current => {
                warning = Some(format!("Type lookup failed: {error}"));
                Vec::new()
            }
            _ => Vec::new(),
        };
        let hover = self.current_dialog.as_mut()?.lsp_hover()?;
        if !hover.finish_types(id, targets) {
            return None;
        }
        Some(warning.map_or(Action::Refresh, Action::PrintWarning))
    }
}

fn type_targets(value: &Value) -> Vec<HoverAction> {
    let entries = match value {
        Value::Array(values) => values.as_slice(),
        other => std::slice::from_ref(other),
    };
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|entry| {
            let location = if let Some(uri) = entry.get("targetUri") {
                Location {
                    uri: uri.as_str()?.to_owned(),
                    range: serde_json::from_value(
                        entry
                            .get("targetSelectionRange")
                            .or_else(|| entry.get("targetRange"))?
                            .clone(),
                    )
                    .ok()?,
                }
            } else {
                serde_json::from_value(entry.clone()).ok()?
            };
            let target = navigation_target(location)?;
            if !seen.insert((target.path.clone(), target.line, target.column)) {
                return None;
            }
            let label = format!(
                "Go to {}:{}:{}",
                target.path,
                target.line.saturating_add(1),
                target.column.saturating_add(1)
            );
            Some(HoverAction {
                label,
                action: open_target(target),
            })
        })
        .collect()
}

fn navigation_target(location: Location) -> Option<plugin::PluginLocation> {
    let path = lsp_file_path(&location.uri).ok()?;
    let start = location.range.start;
    let end = location.range.end;
    if !Path::new(&path).is_absolute() || (start.line, start.character) > (end.line, end.character)
    {
        return None;
    }
    Some(plugin::PluginLocation {
        path,
        line: start.line,
        column: start.character,
        column_encoding: plugin::LocationColumnEncoding::Utf16,
    })
}

fn open_target(target: plugin::PluginLocation) -> Action {
    Action::OpenLocation(target, plugin::OpenLocationTarget::Current)
}

pub(super) fn actions(groups: Vec<crate::lsp::CommandLinkGroup>) -> Vec<HoverAction> {
    let mut actions = Vec::new();
    for group in groups {
        for command in group.commands {
            let (label, action) = match command.command.as_str() {
                "rust-analyzer.gotoLocation" => {
                    let Some(action) = command
                        .arguments
                        .as_deref()
                        .and_then(|args| args.first())
                        .and_then(|arg| serde_json::from_value(arg.clone()).ok())
                        .and_then(navigation_target)
                        .map(open_target)
                    else {
                        continue;
                    };
                    let mut label = format!("Go to {}", command.title);
                    if let Some(path) = command
                        .tooltip
                        .filter(|t| !t.is_empty() && *t != command.title)
                    {
                        label.push_str(&format!(" ({path})"));
                    }
                    (label, action)
                }
                name if name.starts_with("rust-analyzer.") => continue,
                _ => {
                    let label = match group.title.as_deref().map(str::trim) {
                        None | Some("") => command.title.clone(),
                        Some(title) => format!("{title}: {}", command.title),
                    };
                    (label, Action::ExecuteLspCommand(Box::new(command.into())))
                }
            };
            actions.push(HoverAction { label, action });
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_type_targets_accept_single_locations_and_distinct_selection_ranges() {
        let uri = crate::lsp::file_uri(std::env::temp_dir().join("type name.rs")).unwrap();
        let range = json!({"start":{"line":3,"character":5},"end":{"line":3,"character":9}});
        let location = json!({"uri":uri,"range":range});
        let link = json!({"targetUri":uri,"targetSelectionRange":range,"targetRange":{
            "start":{"line":0,"character":0},"end":{"line":7,"character":0}}});
        assert_eq!(type_targets(&location).len(), 1);
        assert!(type_targets(&Value::Null).is_empty());
        let targets = type_targets(
            &json!([link,location,{"uri":"https://bad","range":range},{},
            {"uri":uri,"range":{"start":{"line":6,"character":0},"end":{"line":7,"character":0}}}]),
        );
        assert_eq!(targets.len(), 2);
        assert!(targets[0].label.ends_with("type name.rs:4:6"));
        assert!(targets[1].label.ends_with("type name.rs:7:1"));
    }

    #[tokio::test]
    async fn hover_type_request_waits_for_focus_and_does_not_reopen_closed_hover() {
        let path = std::env::temp_dir().join("red-focused-hover.rs");
        let config = Config::default();
        let (tx, mut requests) = tokio::sync::mpsc::channel(8);
        let (_responses, rx) = tokio::sync::mpsc::channel(8);
        let mut lsp = crate::lsp::RealLspClient::with_test_channels(
            tx,
            rx,
            config.lsp.servers["rust"].clone(),
            std::env::temp_dir(),
        );
        lsp.set_test_capabilities(
            serde_json::from_value(json!({"typeDefinitionProvider":true})).unwrap(),
        );
        let mut editor = Editor::with_size(
            Box::new(lsp),
            80,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some(path.to_string_lossy().into_owned()),
                "😀 value".into(),
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor.window_mut().cx = 2;
        editor.track_hover(42);
        let reply = ResponseMessage {
            id: 42,
            request: None,
            result: json!({"contents":"Type docs"}),
        };
        assert!(matches!(
            editor.hover_action(&reply),
            Some(Action::ShowDialog)
        ));
        assert!(requests.try_recv().is_err());
        editor.request_hover().await.unwrap();
        let crate::lsp::OutboundMessage::Request(req) = requests.try_recv().unwrap() else {
            panic!("expected type request")
        };
        assert_eq!(req.method, "textDocument/typeDefinition");
        assert_eq!(req.params["position"], json!({"line":0,"character":3}));
        editor
            .test_execute_production_action(Action::CloseDialog)
            .await
            .unwrap();
        let response = InboundMessage::Message(ResponseMessage {
            id: req.id,
            request: Some(req),
            result: Value::Null,
        });
        assert!(editor.hover_type_response(&response).is_none());
        assert!(editor.current_dialog.is_none());
    }
}
