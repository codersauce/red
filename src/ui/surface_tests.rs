//! Draws every shared terminal surface and checks the frame they have in common.

use std::sync::{Arc, Mutex};

use serde_json::json;

use super::{completion::CompletionUI, draw_keymap_hints, Component, *};
use crate::{
    buffer::Buffer, config::Config, editor::Editor, highlighter::LanguageRegistry,
    lsp::manager::LspManager, notification::NotificationCenter, theme::ThemeMode,
};

const HEIGHT: usize = 30;

pub(super) fn themes() -> Vec<(&'static str, Theme)> {
    ["red", "red-light", "github-dark-high-contrast"]
        .into_iter()
        .map(|name| {
            let path = format!("{}/themes/{name}.json", env!("CARGO_MANIFEST_DIR"));
            (name, crate::theme::parse_vscode_theme(&path).unwrap())
        })
        .collect()
}

fn picker_item(index: usize) -> PickerItem {
    serde_json::from_value(json!({
        "id": format!("item-{index}"),
        "label": format!("item {index}"),
        "detail": "detail",
    }))
    .unwrap()
}

fn theme_entries() -> Vec<ThemeCatalogEntry> {
    vec![ThemeCatalogEntry {
        name: "Red".into(),
        file: "red.json".into(),
        mode: Some(ThemeMode::Dark),
        detail: "bundled".into(),
    }]
}

/// Every modal and popup, with enough content to draw its rows and footer.
pub(super) fn surfaces(theme: &Theme, width: usize) -> Vec<(&'static str, Box<dyn Component>)> {
    let view = SurfaceView {
        theme,
        width,
        height: HEIGHT - 2,
    };
    let anchored = || AnchoredView {
        surface: view,
        anchor: (4, 4),
        offset: 0,
    };
    let registry = Arc::new(LanguageRegistry::bundled());
    let config = Config::default();
    let editor = Editor::with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        width,
        HEIGHT,
        config,
        theme.clone(),
        vec![Buffer::new(None, "alpha\n".into())],
    )
    .unwrap();
    let mut center = NotificationCenter::default();
    let mut completion = CompletionUI::with_theme(theme);
    completion.show_with_bounds(
        (0..20)
            .map(|index| {
                serde_json::from_value(json!({ "label": format!("item_{index}") })).unwrap()
            })
            .collect(),
        4,
        4,
        width,
        HEIGHT - 2,
    );
    vec![
        (
            "picker",
            Box::new(Picker::new_dynamic(
                Some("Picker".into()),
                &editor,
                (0..40).map(picker_item).collect(),
                1,
                PickerOptions::default(),
            )),
        ),
        (
            "legacy picker",
            Box::new(Picker::new(
                Some("Picker".into()),
                &editor,
                &["alpha".into(), "beta".into()],
                None,
            )),
        ),
        (
            "themes",
            Box::new(ThemeBrowser::new(
                &editor,
                theme_entries(),
                None,
                false,
                "red.json",
                Default::default(),
                None,
            )),
        ),
        (
            "themes for light mode",
            Box::new(ThemeBrowser::new(
                &editor,
                theme_entries(),
                Some(ThemeMode::Light),
                true,
                "red.json",
                Default::default(),
                None,
            )),
        ),
        ("completion", Box::new(completion)),
        (
            "confirmation",
            Box::new(Confirmation::new_callback(
                &view,
                "Delete branch",
                "feature/old",
                PickerHandle::from_raw(1),
            )),
        ),
        (
            "input",
            Box::new(InputPrompt::new(&view, "Rename", "old", Action::Print)),
        ),
        (
            "composer",
            Box::new(AgentComposer::new(
                &view,
                Some("Prompt".into()),
                1,
                String::new(),
                Vec::new(),
                "agent".into(),
            )),
        ),
        (
            "info",
            Box::new(Info::for_view(view, (4, 4), "some information".into())),
        ),
        (
            "unavailable command",
            Box::new(UnavailableNotice::new(&view, "Example is unavailable.")),
        ),
        (
            "hover",
            Box::new(HoverInfo::for_view(
                anchored(),
                registry.clone(),
                "# Title\n\nSome documentation.".into(),
                HoverInfoFormat::Markdown,
                Vec::new(),
                Some(HoverFocus::Focused),
            )),
        ),
        (
            "diagnostics",
            Box::new(DiagnosticInfo::for_view(
                anchored(),
                vec![serde_json::from_value(json!({
                    "range": {
                        "start": { "line": 0, "character": 0 },
                        "end": { "line": 0, "character": 1 }
                    },
                    "severity": 1,
                    "message": "mismatched types"
                }))
                .unwrap()],
            )),
        ),
        (
            "messages",
            Box::new(MessagesPanel::new(
                messages::tests::view(vec![
                    messages::tests::message_row(&mut center, "First".into(), "red".into()),
                    messages::tests::message_row(&mut center, "Second".into(), "red".into()),
                ]),
                width,
                HEIGHT - 2,
                theme,
            )),
        ),
        (
            "inline history",
            Box::new(InlineHistoryPanel::for_view(
                view,
                registry.clone(),
                vec![InlineHistoryRow {
                    text: "comment\nsrc/main.rs".into(),
                    running: false,
                }],
                0,
                "detail".into(),
                0,
                false,
                String::new(),
                false,
                "History".into(),
                false,
                std::time::Instant::now(),
                Arc::default(),
            )),
        ),
        ("welcome", Box::new(WelcomePanel::new(&view, false))),
        (
            "statusline layout",
            Box::new(StatuslineLayoutPanel::for_view(
                view,
                &Config::default().statusline,
            )),
        ),
        (
            "copilot",
            Box::new(CopilotSignInDialog::new(
                &view,
                Arc::new(Mutex::new(CopilotSignInModel {
                    user_code: "ABCD-1234".into(),
                    command: json!({}),
                    phase: CopilotSignInPhase::Ready,
                    clipboard_copied: false,
                })),
            )),
        ),
        (
            "inline assist",
            Box::new(InlineAssistPopup::for_layout(
                theme,
                Vec::new(),
                None,
                None,
                "selection",
                InlineAssistPopupState::Prompt {
                    initial: "explain".into(),
                    refining: false,
                },
                anchored().layout(),
            )),
        ),
        (
            "what's new",
            Box::new(WhatsNewPanel::for_view(
                view,
                registry.clone(),
                crate::whats_new::ReleaseNotes {
                    version: "1.0.0".into(),
                    markdown: "### Features\n\n- Something new".into(),
                    release_url: "https://example.test".into(),
                    published_at: None,
                },
                None,
            )),
        ),
        (
            "learn",
            Box::new(LearnHub::for_view(view, Default::default())),
        ),
    ]
}

fn is_edge(cell: &render_buffer::Cell) -> bool {
    matches!(cell.c, '│' | '├' | '┤')
}

/// Finds the outermost frame and checks that it is closed.
fn assert_closed_frame(name: &str, buffer: &RenderBuffer) -> ScreenRect {
    let text = || {
        buffer
            .cells
            .chunks(buffer.width)
            .map(|row| {
                row.iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let at = |x: usize, y: usize| &buffer.cells[y * buffer.width + x];
    let first = buffer
        .cells
        .iter()
        .position(|cell| cell.c == '╭')
        .unwrap_or_else(|| panic!("{name} has no rounded frame\n{}", text()));
    let (x, y) = (first % buffer.width, first / buffer.width);
    let right = (x + 1..buffer.width)
        .rev()
        .find(|column| at(*column, y).c == '╮')
        .unwrap_or_else(|| panic!("{name} has no top-right corner\n{}", text()));
    let bottom = (y + 1..buffer.height)
        .find(|row| at(x, *row).c == '╰')
        .unwrap_or_else(|| panic!("{name} has no bottom-left corner\n{}", text()));
    assert_eq!(at(right, bottom).c, '╯', "{name}\n{}", text());
    for row in y + 1..bottom {
        assert!(
            is_edge(at(x, row)),
            "{name} left edge, row {row}\n{}",
            text()
        );
        assert!(
            is_edge(at(right, row)),
            "{name} right edge, row {row}\n{}",
            text()
        );
    }
    assert!(
        !buffer
            .cells
            .iter()
            .any(|cell| matches!(cell.c, '┌' | '┐' | '└' | '┘')),
        "{name} mixes square corners\n{}",
        text()
    );
    ScreenRect {
        x,
        y,
        width: right - x + 1,
        height: bottom - y + 1,
    }
}

#[test]
fn every_surface_draws_the_same_closed_opaque_frame() {
    let mut transparent = std::collections::BTreeMap::new();
    for (theme_name, theme) in themes() {
        for width in [60, 100, 160] {
            for (surface, component) in surfaces(&theme, width) {
                let name = format!("{surface} at {width} in {theme_name}");
                let mut buffer = RenderBuffer::new(width, HEIGHT, &theme.style);
                component.draw(&mut buffer).unwrap();
                let frame = assert_closed_frame(&name, &buffer);
                for (index, cell) in buffer.cells.iter().enumerate() {
                    let (x, y) = (index % width, index / width);
                    if frame.contains(x, y) {
                        if cell.style.bg.is_none() {
                            transparent
                                .entry(surface)
                                .or_insert_with(|| format!("{name} ({x},{y}) {:?}", cell.text));
                        }
                    } else if surface != "learn" {
                        assert_eq!(cell.c, ' ', "{name}: cell ({x},{y}) outside the frame");
                    }
                }
            }
        }
    }
    assert!(
        transparent.is_empty(),
        "transparent cells: {transparent:#?}"
    );
}

#[test]
fn hints_menus_and_shortcuts_use_the_shared_frame() {
    for (theme_name, theme) in themes() {
        for width in [60, 100, 160] {
            let mut buffer = RenderBuffer::new(width, HEIGHT, &theme.style);
            let hints = [KeymapHint {
                key: "b".into(),
                label: "Buffer picker".into(),
                is_group: false,
            }];
            draw_keymap_hints(&mut buffer, &theme, "Space", &hints).unwrap();
            assert_closed_frame(&format!("keymap hints in {theme_name}"), &buffer);

            let mut buffer = RenderBuffer::new(width, HEIGHT, &theme.style);
            let mut menu = ActionMenu::default();
            menu.open();
            menu.render(
                &mut buffer,
                &theme,
                &[UiAction::new("close", "Esc", "Close")],
            );
            assert_closed_frame(&format!("action menu in {theme_name}"), &buffer);

            let mut buffer = RenderBuffer::new(width, HEIGHT, &theme.style);
            KeyboardShortcuts::new(
                "Editor".into(),
                vec![ShortcutEntry::new("Editor", "x", "Delete")],
                Vec::new(),
            )
            .render(&mut buffer, &theme)
            .unwrap();
            assert_closed_frame(&format!("shortcuts in {theme_name}"), &buffer);
        }
    }
}

#[test]
fn every_footer_shows_its_essential_actions() {
    let theme = Theme::default();
    for width in [60, 100, 160] {
        for (name, surface) in surfaces(&theme, width) {
            let mut buffer = RenderBuffer::new(width, HEIGHT, &theme.style);
            surface.draw(&mut buffer).unwrap();
            let text = buffer
                .cells
                .chunks(width)
                .map(|row| {
                    row.iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            for action in surface.surface_actions() {
                if action.priority != ActionPriority::Essential || !action.enabled {
                    continue;
                }
                let full = format!("{} {}", action.key, action.label);
                let compact = format!(
                    "{} {}",
                    action.compact_key.as_deref().unwrap_or(&action.key),
                    action.compact_label.as_deref().unwrap_or(&action.label)
                );
                assert!(
                    text.contains(&full) || text.contains(&compact),
                    "{name} at {width} hides {full:?}\n{text}"
                );
            }
        }
    }
}
