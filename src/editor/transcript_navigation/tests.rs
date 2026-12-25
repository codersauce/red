use super::*;

const PANEL: &str = "agent-conversation";
const WIDTH: usize = 100;
const HEIGHT: usize = 24;

fn default_keys() -> crate::config::Keys {
    toml::from_str::<Config>(include_str!("../../../default_config.toml"))
        .unwrap()
        .keys
}

struct Fixture {
    editor: Editor,
    buffer: RenderBuffer,
    runtime: Runtime,
}

impl Fixture {
    /// An editor with a long answer in a panel that has the focus.
    fn new() -> Self {
        let config = Config {
            keys: default_keys(),
            ..Config::default()
        };
        let mut editor = Editor::with_size(
            Box::new(crate::lsp::LspManager::new(config.lsp.clone())),
            WIDTH,
            HEIGHT,
            config,
            Theme::default(),
            vec![Buffer::new(None, "document one\ndocument two".into())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor.test_create_text_panel(
            PANEL,
            plugin::PanelConfig {
                side: plugin::PanelSide::Right,
                width: 48,
                title: Some("Agent".into()),
                composer: Some(plugin::TextPanelComposerConfig {
                    placeholder: "Ask".into(),
                    rows: 3,
                }),
                ..plugin::PanelConfig::default()
            },
        );
        let answer = (1..=60)
            .map(|line| format!("answer {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        editor.test_update_text_panel(
            PANEL,
            [
                (plugin::TextPanelBlockKind::User, "The question"),
                (plugin::TextPanelBlockKind::Agent, &answer),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (kind, text))| plugin::TextPanelBlock {
                id: format!("block:{index}"),
                kind,
                format: plugin::TextPanelBlockFormat::Plain,
                text: text.into(),
            })
            .collect(),
        );
        assert!(editor.panel_manager.focus_panel(PANEL, WIDTH));
        let mut fixture = Self {
            editor,
            buffer: RenderBuffer::new(WIDTH, HEIGHT, &Style::default()),
            runtime: Runtime::new(),
        };
        // The live end is on the screen before anyone scrolls.
        fixture.screen();
        fixture
    }

    async fn send(&mut self, event: Event) {
        self.editor
            .process_editor_event(
                event,
                &mut self.buffer,
                &mut self.runtime,
                EventRenderMode::Immediate,
            )
            .await
            .unwrap();
    }

    async fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.send(Event::Key(KeyEvent::new(code, modifiers))).await;
    }

    async fn alt(&mut self, character: char) {
        self.key(KeyCode::Char(character), KeyModifiers::ALT).await;
    }

    async fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) {
        self.send(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }))
        .await;
    }

    fn screen(&mut self) -> Vec<String> {
        self.editor.render(&mut self.buffer).unwrap();
        (0..HEIGHT)
            .map(|y| {
                (0..WIDTH)
                    .map(|x| self.buffer.cells[y * WIDTH + x].text.as_str())
                    .collect()
            })
            .collect()
    }

    fn shows(&mut self, text: &str) -> bool {
        self.screen().iter().any(|row| row.contains(text))
    }

    fn cell_of(&mut self, text: &str) -> (u16, u16) {
        let (y, row) = self
            .screen()
            .into_iter()
            .enumerate()
            .find(|(_, row)| row.contains(text))
            .unwrap_or_else(|| panic!("{text:?} is not on screen"));
        let column = row[..row.find(text).unwrap()].chars().count();
        (u16::try_from(column).unwrap(), u16::try_from(y).unwrap())
    }

    fn bind(&mut self, key: &str, action: Action) {
        self.editor
            .config
            .keys
            .normal
            .insert(key.to_string(), KeyAction::Single(action));
    }
}

#[tokio::test]
async fn the_default_keys_work_from_the_prompt_and_leave_the_draft_alone() {
    let mut red = Fixture::new();
    red.key(KeyCode::Tab, KeyModifiers::NONE).await;
    for character in "a draft".chars() {
        red.key(KeyCode::Char(character), KeyModifiers::NONE).await;
    }
    let mode = red.editor.panel_manager.focused_text_panel_cursor_mode();
    assert_eq!(mode, Some(Mode::Insert));

    red.alt('u').await;
    assert!(red.shows("answer 1 "));
    red.alt('d').await;
    assert!(red.shows("answer 60"));

    red.key(KeyCode::Char('!'), KeyModifiers::NONE).await;
    assert!(red.shows("a draft!"));
    assert_eq!(
        red.editor.panel_manager.focused_text_panel_cursor_mode(),
        mode
    );
}

#[tokio::test]
async fn the_default_keys_work_from_the_transcript() {
    let mut red = Fixture::new();

    red.alt('u').await;
    assert!(red.shows("answer 1 "));
    red.key(KeyCode::Char('j'), KeyModifiers::NONE).await;
    assert!(red.shows("answer 1 "), "the cursor came along");
    red.alt('d').await;
    assert!(red.shows("answer 60"));
    assert!(red.editor.panel_manager.transcript_focused());
}

#[tokio::test]
async fn rebound_keys_work_and_appear_in_the_labels() {
    let mut red = Fixture::new();
    red.editor.config.keys.normal.remove("Alt-u");
    red.editor.config.keys.normal.remove("Alt-d");
    red.bind("Ctrl-Up", Action::TextPanelAnswerStart);
    red.bind("F8", Action::TextPanelLatestOutput);

    assert!(red.shows("Ctrl-Up"));
    red.alt('u').await;
    assert!(red.shows("answer 60"), "the old key is unbound");
    red.key(KeyCode::Up, KeyModifiers::CONTROL).await;
    assert!(red.shows("answer 1 "));
    assert!(red.shows("Jump to bottom · F8 ↓"));
    red.key(KeyCode::F(8), KeyModifiers::NONE).await;
    assert!(red.shows("answer 60"));
}

#[tokio::test]
async fn a_jump_bound_to_a_letter_does_not_take_it_from_the_prompt() {
    let mut red = Fixture::new();
    red.bind("z", Action::TextPanelAnswerStart);
    red.key(KeyCode::Tab, KeyModifiers::NONE).await;

    red.key(KeyCode::Char('z'), KeyModifiers::NONE).await;

    assert!(red.shows("answer 60"));
    assert!(red.shows("› z"), "{:#?}", red.screen());
}

#[tokio::test]
async fn a_jump_wins_over_the_fixed_follow_key_it_is_bound_to() {
    let mut red = Fixture::new();
    let follow = red.editor.config.agent.follow_tool_calls;
    red.alt('f').await;
    assert_ne!(red.editor.config.agent.follow_tool_calls, follow);
    red.alt('f').await;

    red.editor.config.keys.normal.remove("Alt-u");
    red.bind("Alt-f", Action::TextPanelAnswerStart);
    assert!(red.shows("Alt-f"));
    red.alt('f').await;

    assert!(red.shows("answer 1 "));
    assert_eq!(red.editor.config.agent.follow_tool_calls, follow);
}

#[tokio::test]
async fn labels_leave_out_keys_that_do_not_jump_everywhere() {
    let mut red = Fixture::new();
    red.alt('u').await;
    red.editor.config.keys.normal.remove("Alt-d");
    red.bind("j", Action::TextPanelLatestOutput);
    red.editor.config.keys.normal.insert(
        " ".to_string(),
        KeyAction::Nested(HashMap::from([(
            "b".to_string(),
            KeyAction::Single(Action::TextPanelLatestOutput),
        )])),
    );
    assert!(red.shows(" Jump to bottom ↓ "));
    let actions = red.editor.panel_manager.surface_actions();
    assert!(!actions
        .iter()
        .any(|action| action.id == "transcript-latest"));

    red.key(KeyCode::Char('j'), KeyModifiers::NONE).await;
    assert!(red.shows("answer 1 "), "j still moves the cursor");

    red.bind("Ctrl-End", Action::TextPanelLatestOutput);
    assert!(red.shows(" Jump to bottom · Ctrl-End ↓ "));
}

#[tokio::test]
async fn outside_a_text_panel_the_keys_do_nothing() {
    let mut red = Fixture::new();
    red.editor.panel_manager.focus_editor();
    let before = red.screen();
    let key = |character| Event::Key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::ALT));

    for character in ['u', 'd'] {
        assert!(red.editor.handle_event(&key(character)).unwrap().is_none());
        red.send(key(character)).await;
    }

    assert_eq!(red.screen(), before);
}

#[tokio::test]
async fn a_click_on_the_banner_leaves_the_document_focused() {
    let mut red = Fixture::new();
    red.alt('u').await;
    red.editor.panel_manager.focus_editor();
    let banner = red.cell_of("Jump to bottom");

    red.mouse(MouseEventKind::Down(MouseButton::Left), banner)
        .await;
    red.mouse(MouseEventKind::Drag(MouseButton::Left), (3, 1))
        .await;
    red.mouse(MouseEventKind::Up(MouseButton::Left), (3, 1))
        .await;

    assert!(red.shows("answer 60"));
    assert_eq!(red.editor.panel_manager.focused_panel_id(), None);
    assert!(red.editor.is_normal(), "the drag selected document text");
}

#[tokio::test]
async fn a_drag_that_starts_on_an_overlay_selects_nothing() {
    let mut red = Fixture::new();
    let pinned = red.cell_of("The question");

    red.mouse(MouseEventKind::Down(MouseButton::Left), pinned)
        .await;
    red.mouse(
        MouseEventKind::Drag(MouseButton::Left),
        (pinned.0, pinned.1 + 4),
    )
    .await;
    red.mouse(
        MouseEventKind::Up(MouseButton::Left),
        (pinned.0, pinned.1 + 4),
    )
    .await;

    assert!(red.shows("answer 1 "));
    assert!(red
        .editor
        .panel_manager
        .focused_text_selection(WIDTH)
        .is_none());
}

#[test]
fn the_palette_and_the_shortcut_help_list_both_jumps() {
    let keys = default_keys();
    let entries = command_palette::entries(&keys, &[]);
    let help = command_palette::shortcut_entries(&keys, &[], None);
    for (action, title, key) in [
        (
            Action::TextPanelAnswerStart,
            "Go to start of answer",
            "Alt-u",
        ),
        (Action::TextPanelLatestOutput, "Jump to bottom", "Alt-d"),
    ] {
        let entry = entries.iter().find(|entry| entry.action == action).unwrap();
        assert_eq!(entry.title, title);
        assert_eq!(entry.shortcuts, [key]);
        assert!(help
            .iter()
            .any(|entry| entry.label == title && entry.key == key));
    }
}

#[tokio::test]
async fn the_panels_shortcut_help_names_the_bound_keys() {
    let mut red = Fixture::new();
    red.screen();
    let actions = red.editor.panel_manager.surface_actions();
    for key in ["Alt-u", "Alt-d"] {
        assert!(actions.iter().any(|action| action.key == key), "{key}");
    }
}
