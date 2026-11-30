//! Projects live editor state into immutable inputs for transient UI surfaces.
//!
//! Public constructors accept the editor for existing library callers. Widget
//! implementation and layout consume only the specific view and data they need.

use std::path::PathBuf;

use super::Editor;
use crate::lsp::CommandLinkGroup;
use crate::lsp::Diagnostic;
use crate::ui::{AnchoredView, Info, PickerSource, PickerView, SurfaceSource, SurfaceView};
use crate::ui::{
    DiagnosticInfo, FilePicker, HoverInfo, HoverInfoFormat, InlineAssistPopup,
    InlineAssistPopupState, OverlayLayout, ScreenRect, StatuslineLayoutPanel,
};

impl SurfaceSource for Editor {
    fn surface_view(&self) -> SurfaceView<'_> {
        SurfaceView {
            theme: &self.theme,
            width: self.vwidth(),
            height: self.vheight(),
        }
    }
}

impl Editor {
    pub(crate) fn full_view(&self) -> SurfaceView<'_> {
        SurfaceView {
            theme: &self.theme,
            width: self.vwidth(),
            height: self.inline_history_viewport_height(),
        }
    }

    fn anchored_view(&self) -> AnchoredView<'_> {
        let local = self.cursor_position();
        let anchor = self.render_cursor_position().unwrap_or(local);
        let offset = anchor.1.saturating_sub(local.1);
        let mut view = self.surface_view();
        view.height = view.height.saturating_add(offset);
        AnchoredView {
            surface: view,
            anchor,
            offset,
        }
    }
}

impl PickerSource for Editor {
    fn picker_view(&self) -> PickerView<'_> {
        PickerView {
            surface: self.surface_view(),
            registry: self.highlighter.registry_ref(),
            config: &self.config.picker,
            preferences: &self.preferences,
        }
    }
}

impl DiagnosticInfo {
    pub fn new(editor: &Editor, diagnostics: Vec<Diagnostic>) -> Self {
        Self::for_view(editor.anchored_view(), diagnostics)
    }
}

impl FilePicker {
    #[cfg(test)]
    pub(crate) fn loading_with_root(editor: &Editor, root_path: PathBuf) -> Self {
        Self::from_parts(
            &editor.picker_view(),
            editor.file_picker_cache.clone(),
            root_path,
        )
    }
    pub fn new(editor: &Editor, root_path: PathBuf) -> anyhow::Result<Self> {
        Ok(Self::for_view(
            &editor.picker_view(),
            editor.file_picker_cache.clone(),
            root_path,
        ))
    }
}

impl HoverInfo {
    pub fn new(
        editor: &Editor,
        source: String,
        format: HoverInfoFormat,
        action_groups: Vec<CommandLinkGroup>,
    ) -> Self {
        Self::for_view(
            editor.anchored_view(),
            editor.language_registry(),
            source,
            format,
            action_groups,
        )
    }
}

impl Info {
    pub fn new(editor: &Editor, text: String) -> Self {
        Self::for_view(editor.surface_view(), editor.cursor_position(), text)
    }
}

impl InlineAssistPopup {
    pub(crate) fn new_in_layout(
        editor: &Editor,
        scope: impl Into<String>,
        state: InlineAssistPopupState,
        layout: OverlayLayout,
    ) -> Self {
        let is_prompt = matches!(state, InlineAssistPopupState::Prompt { .. });
        let navigation = (!is_prompt)
            .then(|| editor.current_inline_navigation())
            .flatten();
        let context_label = is_prompt
            .then(|| editor.inline_comment_context_label())
            .flatten();
        Self::for_layout(
            &editor.theme,
            editor.inline_prompt_history(),
            navigation,
            context_label,
            scope,
            state,
            layout,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_avoiding_rows(
        editor: &Editor,
        scope: impl Into<String>,
        state: InlineAssistPopupState,
        avoid_rows: Option<(usize, usize)>,
    ) -> Self {
        Self::new_in_layout(
            editor,
            scope,
            state,
            editor.inline_dialog_layout(avoid_rows),
        )
    }
    pub fn new(editor: &Editor, scope: impl Into<String>, state: InlineAssistPopupState) -> Self {
        Self::new_in_layout(editor, scope, state, editor.inline_dialog_layout(None))
    }
}

impl StatuslineLayoutPanel {
    pub fn new(editor: &Editor) -> Self {
        Self::for_view(editor.surface_view(), &editor.config.statusline)
    }
}

impl Editor {
    fn inline_dialog_layout(&self, avoid_rows: Option<(usize, usize)>) -> OverlayLayout {
        let anchored = self.anchored_view();
        OverlayLayout {
            viewport: ScreenRect {
                x: 0,
                y: 0,
                width: anchored.surface.width,
                height: anchored.surface.height,
            },
            anchor: anchored.anchor,
            avoid_rows,
            protected_rows: None,
        }
    }
}
