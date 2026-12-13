//! Keep hover replies tied to their originating view and turn client-side
//! navigation commands into the same location opens used by other surfaces.
use super::*;
use crate::ui::{HoverAction, HoverFocus};

#[derive(PartialEq)]
struct Origin {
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
            hover.focus();
            return Ok(());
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
        let focus = if pending.focus {
            HoverFocus::Focused
        } else {
            HoverFocus::Preview
        };
        let popup = HoverInfo::for_view(
            self.anchored_view(),
            self.language_registry(),
            text,
            format,
            actions(groups),
            Some(focus),
        );
        self.current_dialog = Some(Box::new(popup));
        Some(Action::ShowDialog)
    }
}

fn location_action(location: Location) -> Option<Action> {
    let path = lsp_file_path(&location.uri).ok()?;
    let start = location.range.start;
    let end = location.range.end;
    if !Path::new(&path).is_absolute() || (start.line, start.character) > (end.line, end.character)
    {
        return None;
    }
    Some(Action::OpenLocation(
        plugin::PluginLocation {
            path,
            line: start.line,
            column: start.character,
            column_encoding: plugin::LocationColumnEncoding::Utf16,
        },
        plugin::OpenLocationTarget::Current,
    ))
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
                        .and_then(location_action)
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
