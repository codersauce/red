use super::*;

const WIDTH: usize = 120;
/// Leaves ten rows for the transcript of [`panel_with`].
const HEIGHT: usize = 17;
const PANEL_WIDTH: usize = 44;

fn block(index: usize, kind: TextPanelBlockKind, text: &str) -> TextPanelBlock {
    TextPanelBlock {
        id: format!("block:{index}"),
        kind,
        format: TextPanelBlockFormat::Plain,
        text: text.to_string(),
    }
}

/// `first 1`, `first 2` and so on, each on its own row.
fn lines(name: &str, count: usize) -> String {
    (1..=count)
        .map(|line| format!("{name} {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn panel_with(blocks: &[(TextPanelBlockKind, String)]) -> PanelManager {
    sized_panel_with(PANEL_WIDTH, blocks)
}

fn sized_panel_with(width: usize, blocks: &[(TextPanelBlockKind, String)]) -> PanelManager {
    let mut manager = PanelManager::default();
    manager.create_text_panel(
        "agent".to_string(),
        PanelConfig {
            side: PanelSide::Right,
            width,
            title: Some("Agent".to_string()),
            // A panel with a prompt is never narrower than this.
            composer: (width >= MIN_READABLE_PANE_WIDTH).then(|| TextPanelComposerConfig {
                placeholder: "Ask".to_string(),
                rows: 1,
            }),
            ..PanelConfig::default()
        },
    );
    manager.set_transcript_jump_keys(TranscriptJumpKeys {
        answer: Some("Alt-u".to_string()),
        latest: Some("Alt-d".to_string()),
    });
    update(&mut manager, blocks);
    manager.focus_composer("agent", true);
    // The live end is on the screen before anyone scrolls.
    screen(&manager);
    manager
}

fn update(manager: &mut PanelManager, blocks: &[(TextPanelBlockKind, String)]) {
    let blocks = blocks
        .iter()
        .enumerate()
        .map(|(index, (kind, text))| block(index, kind.clone(), text))
        .collect();
    manager.update_text_panel("agent", blocks, HEIGHT - 2, WIDTH);
}

/// Two long answers. The second question takes more rows than one.
fn conversation() -> Vec<(TextPanelBlockKind, String)> {
    use TextPanelBlockKind::{Agent, User};
    vec![
        (User, "What is first?".to_string()),
        (Agent, lines("first", 30)),
        (User, "What is second?\nIn other words.".to_string()),
        (Agent, lines("second", 30)),
    ]
}

fn screen_of(manager: &PanelManager, height: usize) -> (Vec<String>, RenderBuffer) {
    let mut buffer = RenderBuffer::new(WIDTH, height, &Style::default());
    manager.render(&mut buffer, &Theme::default());
    let rows = (0..height)
        .map(|y| {
            (0..WIDTH)
                .map(|x| buffer.cells[y * WIDTH + x].text.as_str())
                .collect()
        })
        .collect();
    (rows, buffer)
}

fn screen(manager: &PanelManager) -> Vec<String> {
    screen_of(manager, HEIGHT).0
}

fn transcript(manager: &PanelManager) -> Vec<String> {
    let rows = panel(manager).visible_rows(HEIGHT - 2, PANEL_WIDTH);
    screen(manager)[2..2 + rows].to_vec()
}

fn panel(manager: &PanelManager) -> &TextPanel {
    &manager.text_panels["agent"]
}

fn jump(manager: &mut PanelManager, jump: TranscriptJump) {
    assert!(manager.jump_in_transcript(jump, WIDTH, HEIGHT));
}

fn focus_transcript(manager: &mut PanelManager) {
    assert!(manager.focus_focused_text_scrollback(WIDTH));
}

fn wheel(manager: &mut PanelManager, delta: isize) {
    manager.handle_mouse_scroll("agent", delta, HEIGHT - 2, WIDTH, 0);
}

/// The screen cell where `text` starts.
fn cell_of(manager: &PanelManager, text: &str) -> (usize, usize) {
    screen(manager)
        .iter()
        .enumerate()
        .find_map(|(y, row)| Some((row[..row.find(text)?].chars().count(), y)))
        .unwrap_or_else(|| panic!("{text:?} is not on screen: {:#?}", screen(manager)))
}

fn press(manager: &mut PanelManager, (x, y): (usize, usize)) -> bool {
    manager.press_transcript_overlay(x, y, WIDTH, HEIGHT)
}

fn cursor_line(manager: &PanelManager) -> String {
    let (_, y) = manager
        .focused_text_panel_cursor_position(WIDTH, HEIGHT)
        .expect("the cursor is in the window");
    screen(manager)[y].clone()
}

#[test]
fn the_question_is_pinned_only_once_it_is_out_of_sight() {
    let mut manager = panel_with(&conversation());
    let top = |manager: &PanelManager| transcript(manager)[0].clone();
    assert!(top(&manager).contains("What is second? In other words."));
    assert!(top(&manager).contains("Alt-u"));

    // At every position either the card or the pinned line shows the question.
    manager
        .text_panels
        .get_mut("agent")
        .unwrap()
        .scroll_to_top();
    let last = panel(&manager).max_scroll(HEIGHT - 2, PANEL_WIDTH);
    for scroll in 0..=last {
        let layout = panel(&manager).layout(PANEL_WIDTH);
        let turn = layout
            .turns()
            .rev()
            .find(|turn| turn.question.start <= scroll)
            .unwrap();
        let question_in_sight = scroll + 1 < turn.question.end;
        assert_eq!(
            top(&manager).contains("Alt-u"),
            !question_in_sight,
            "{scroll}"
        );
        wheel(&mut manager, 1);
    }
}

#[test]
fn the_pinned_question_follows_the_answer_at_the_top() {
    let mut manager = panel_with(&conversation());
    assert!(transcript(&manager)[0].contains("What is second?"));

    wheel(&mut manager, -35);

    let rows = transcript(&manager);
    assert!(rows[0].contains("What is first?"), "{rows:#?}");
    assert!(rows[1].contains("first "), "{rows:#?}");
}

#[test]
fn a_long_question_is_cut_and_leaves_room_for_the_key() {
    let question = "word ".repeat(40);
    let manager = panel_with(&[
        (TextPanelBlockKind::User, question),
        (TextPanelBlockKind::Agent, lines("answer", 30)),
    ]);

    let row = &transcript(&manager)[0];
    assert!(
        row.contains("word…  Alt-u") || row.contains("…  Alt-u"),
        "{row}"
    );
}

#[test]
fn queued_messages_are_not_questions() {
    let mut blocks = conversation();
    blocks.push((TextPanelBlockKind::Queued, lines("queued", 14)));
    let mut manager = panel_with(&blocks);
    assert!(transcript(&manager)[0].contains("What is second?"));

    jump(&mut manager, TranscriptJump::Answer);
    assert!(transcript(&manager)[1].contains("second 1"));
}

#[test]
fn a_question_without_an_answer_is_not_pinned() {
    let manager = panel_with(&[
        (TextPanelBlockKind::User, "Anyone there?".to_string()),
        (TextPanelBlockKind::Queued, lines("queued", 30)),
    ]);

    assert!(!transcript(&manager)[0].contains("Alt-u"));
}

#[test]
fn a_transcript_without_a_question_has_only_the_banner() {
    let mut manager = panel_with(&[(TextPanelBlockKind::Agent, lines("answer", 30))]);
    assert!(!transcript(&manager)[0].contains("Alt-u"));

    wheel(&mut manager, -5);
    let before = transcript(&manager);
    jump(&mut manager, TranscriptJump::Answer);
    assert_eq!(transcript(&manager), before);
    assert!(
        before[9].contains("Jump to bottom · Alt-d ↓"),
        "{before:#?}"
    );
}

#[test]
fn answers_are_visited_one_at_a_time() {
    let mut manager = panel_with(&conversation());

    jump(&mut manager, TranscriptJump::Answer);
    let rows = transcript(&manager);
    assert!(rows[0].contains("What is second?"), "{rows:#?}");
    assert!(rows[1].contains("second 1"), "{rows:#?}");

    jump(&mut manager, TranscriptJump::Answer);
    let rows = transcript(&manager);
    assert!(rows[0].contains("What is first?"), "{rows:#?}");
    assert!(rows[1].contains("first 1"), "{rows:#?}");

    jump(&mut manager, TranscriptJump::Answer);
    assert_eq!(
        transcript(&manager),
        rows,
        "there is no answer before the first"
    );

    jump(&mut manager, TranscriptJump::Latest);
    assert!(panel(&manager).follow_tail);
    assert!(transcript(&manager)[9].contains("second 30"));
}

#[test]
fn an_answer_starts_with_the_agent_activity() {
    let mut blocks = conversation();
    blocks.insert(
        3,
        (TextPanelBlockKind::Action, "Activity · 3 actions".into()),
    );
    let mut manager = panel_with(&blocks);

    jump(&mut manager, TranscriptJump::Answer);

    assert!(transcript(&manager)[1].contains("Activity · 3 actions"));
}

#[test]
fn the_text_stays_still_while_the_answer_grows() {
    let mut blocks = conversation();
    let mut manager = panel_with(&blocks);
    jump(&mut manager, TranscriptJump::Answer);
    let before = transcript(&manager);
    assert!(before[9].contains("Jump to bottom · Alt-d ↓"));

    blocks[3].1.push_str("\nsecond 31\nsecond 32");
    update(&mut manager, &blocks);

    let after = transcript(&manager);
    assert_eq!(after[..9], before[..9]);
    assert!(after[9].contains("New output · Alt-d ↓"), "{after:#?}");

    jump(&mut manager, TranscriptJump::Latest);
    assert!(transcript(&manager)[9].contains("second 32"));
    wheel(&mut manager, -3);
    assert!(
        transcript(&manager)[9].contains("Jump to bottom"),
        "output that was on the screen is no longer new"
    );
}

#[test]
fn a_short_answer_can_be_held_before_it_outgrows_the_window() {
    let question = (TextPanelBlockKind::User, "Short?".to_string());
    let mut manager = panel_with(&[
        question.clone(),
        (TextPanelBlockKind::Agent, lines("line", 2)),
    ]);
    jump(&mut manager, TranscriptJump::Answer);
    assert!(transcript(&manager)[5].contains("line 1"));

    update(
        &mut manager,
        &[question, (TextPanelBlockKind::Agent, lines("line", 30))],
    );

    let rows = transcript(&manager);
    assert!(rows[5].contains("line 1"), "{rows:#?}");
    assert!(rows[9].contains("New output"), "{rows:#?}");
}

#[test]
fn jumps_keep_the_draft_the_prompt_cursor_and_the_focus() {
    let mut manager = panel_with(&conversation());
    for character in "draft".chars() {
        let key = crossterm::event::KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE);
        manager.handle_focused_text_input(&Event::Key(key), WIDTH);
    }
    let prompt = |manager: &PanelManager| {
        let composer = panel(manager).composer.as_ref().unwrap();
        (
            composer.focused,
            composer.prompt.text(),
            composer.prompt.cursor(),
            composer.prompt.mode(),
        )
    };
    let before = prompt(&manager);
    assert_eq!(before.1, "draft");

    jump(&mut manager, TranscriptJump::Answer);
    assert_eq!(prompt(&manager), before);
    let banner = cell_of(&manager, "Jump to bottom");
    assert!(press(&mut manager, banner));
    assert_eq!(prompt(&manager), before);
    let pinned = cell_of(&manager, "What is second?");
    assert!(press(&mut manager, pinned));
    assert_eq!(prompt(&manager), before);
}

#[test]
fn a_click_on_the_pinned_question_shows_its_own_answer() {
    let mut manager = panel_with(&conversation());
    let pinned = cell_of(&manager, "What is second?");

    assert!(press(&mut manager, pinned));
    assert!(transcript(&manager)[1].contains("second 1"));
    // Unlike the key, a second click has nowhere else to go.
    assert!(press(&mut manager, pinned));
    assert!(transcript(&manager)[1].contains("second 1"));
}

#[test]
fn a_click_on_the_banner_does_not_move_the_focus() {
    let mut manager = panel_with(&conversation());
    wheel(&mut manager, -5);
    manager.focus_editor();
    let banner = cell_of(&manager, "Alt-d ↓");

    assert!(press(&mut manager, banner));

    assert_eq!(manager.focused_panel_id(), None);
    assert!(panel(&manager).follow_tail);
}

#[test]
fn only_the_label_itself_takes_clicks_on_the_last_row() {
    let mut manager = panel_with(&conversation());
    wheel(&mut manager, -5);
    let (x, y) = cell_of(&manager, "Jump to bottom");
    let left_edge = WIDTH - PANEL_WIDTH + 1;

    assert!(!press(&mut manager, (left_edge, y)));
    assert!(press(&mut manager, (x, y)));
    assert!(manager.release_transcript_overlay());
    assert!(!manager.transcript_overlay_pressed());
}

#[test]
fn a_drag_that_ends_on_an_overlay_selects_no_text_below_it() {
    for (edge, from) in [("What is second?", 5), ("Jump to bottom", 4)] {
        let mut manager = panel_with(&conversation());
        wheel(&mut manager, -5);
        let (x, y) = cell_of(&manager, edge);
        manager.focus_panel_at_position(x, 2 + from, WIDTH, HEIGHT);

        assert!(manager.drag_focused_text_selection(x, y, WIDTH, HEIGHT));

        let panel = panel(&manager);
        let layout = panel.layout(PANEL_WIDTH);
        let (row, _, _) = layout.position(panel.scrollback.cursor).unwrap();
        let beside = if y == 2 { 1 } else { 8 };
        assert_eq!(row - panel.scroll, beside, "{edge}");
    }
}

#[test]
fn the_cursor_line_is_never_covered() {
    let mut manager = panel_with(&conversation());
    focus_transcript(&mut manager);
    let step = |manager: &mut PanelManager, motion| {
        manager
            .text_panels
            .get_mut("agent")
            .unwrap()
            .move_scrollback(motion, 1, HEIGHT - 2, PANEL_WIDTH);
        let line = cursor_line(manager);
        assert!(
            !line.contains("Alt-u") && !line.contains("Alt-d"),
            "{motion:?}: {:#?}",
            screen(manager)
        );
    };
    for _ in 0..70 {
        step(&mut manager, TextPanelMotion::Up);
    }
    for _ in 0..70 {
        step(&mut manager, TextPanelMotion::Down);
    }
    for motion in [
        TextPanelMotion::PageUp,
        TextPanelMotion::ViewportTop,
        TextPanelMotion::ViewportBottom,
        TextPanelMotion::HalfPageUp,
        TextPanelMotion::ViewportMiddle,
        TextPanelMotion::PreviousParagraph,
        TextPanelMotion::PageDown,
        TextPanelMotion::Top,
        TextPanelMotion::NextParagraph,
        TextPanelMotion::Bottom,
    ] {
        step(&mut manager, motion);
    }
    for delta in [-4, -4, -20, 3, 3, 11] {
        wheel(&mut manager, delta);
        let line = cursor_line(&manager);
        assert!(!line.contains("Alt-u") && !line.contains("Alt-d"), "{line}");
    }
}

#[test]
fn moving_to_the_top_and_bottom_of_the_window_does_not_scroll() {
    let mut manager = panel_with(&conversation());
    focus_transcript(&mut manager);
    wheel(&mut manager, -10);
    let scroll = panel(&manager).scroll;
    for motion in [
        TextPanelMotion::ViewportTop,
        TextPanelMotion::ViewportMiddle,
        TextPanelMotion::ViewportBottom,
    ] {
        manager
            .text_panels
            .get_mut("agent")
            .unwrap()
            .move_scrollback(motion, 1, HEIGHT - 2, PANEL_WIDTH);
        assert_eq!(panel(&manager).scroll, scroll, "{motion:?}");
    }
}

#[test]
fn the_banner_steps_aside_for_a_cursor_on_the_last_row() {
    let mut manager = panel_with(&conversation());
    wheel(&mut manager, -5);
    let (_, y) = cell_of(&manager, "Jump to bottom");
    manager.focus_panel_at_position(WIDTH - PANEL_WIDTH + 2, y, WIDTH, HEIGHT);

    assert_eq!(cell_of(&manager, "Jump to bottom").1, y - 1);
    assert!(cursor_line(&manager).contains("second "));
}

#[test]
fn paging_shows_every_line() {
    let mut manager = panel_with(&conversation());
    manager
        .text_panels
        .get_mut("agent")
        .unwrap()
        .scroll_to_top();
    let mut seen = String::new();
    for _ in 0..20 {
        seen.push_str(&transcript(&manager).join("\n"));
        manager.handle_focused_key("page_down", HEIGHT - 2, WIDTH, 0);
    }
    for name in ["first", "second"] {
        for line in 1..=30 {
            assert!(seen.contains(&format!("{name} {line} ")), "{name} {line}");
        }
    }
}

#[test]
fn search_matches_stay_clear_of_the_overlays() {
    let mut manager = panel_with(&conversation());
    focus_transcript(&mut manager);
    let key = |manager: &mut PanelManager, code| {
        let event = Event::Key(crossterm::event::KeyEvent::new(code, KeyModifiers::NONE));
        manager.handle_focused_scrollback_input(&event, HEIGHT - 2, WIDTH, 1);
    };
    key(&mut manager, KeyCode::Char('/'));
    for character in "t 2".chars() {
        key(&mut manager, KeyCode::Char(character));
    }
    key(&mut manager, KeyCode::Enter);
    // Goes through "first 2", "first 20" and so on, then wraps around.
    for repeat in ["n", "N"] {
        for _ in 0..14 {
            key(&mut manager, KeyCode::Char(repeat.chars().next().unwrap()));
            assert!(cursor_line(&manager).contains("first 2"));
        }
    }
}

#[test]
fn links_stay_clear_of_the_overlays() {
    let links = (1..=30)
        .map(|line| format!("- [link {line}](https://example.com/{line})"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut manager = panel_with(&[]);
    manager.update_text_panel(
        "agent",
        vec![
            block(0, TextPanelBlockKind::User, "Links?"),
            TextPanelBlock {
                format: TextPanelBlockFormat::Markdown,
                ..block(1, TextPanelBlockKind::Agent, &links)
            },
        ],
        HEIGHT - 2,
        WIDTH,
    );
    focus_transcript(&mut manager);
    for direction in [
        ScrollbackJumpDirection::Previous,
        ScrollbackJumpDirection::Next,
    ] {
        for _ in 0..32 {
            manager.text_panels.get_mut("agent").unwrap().jump_to_link(
                direction,
                1,
                HEIGHT - 2,
                PANEL_WIDTH,
            );
            assert!(cursor_line(&manager).contains("link "));
        }
    }
}

#[test]
fn a_jump_to_the_prompt_still_lands_on_the_question() {
    let mut manager = panel_with(&conversation());
    focus_transcript(&mut manager);
    for question in ["What is second?", "What is first?"] {
        manager
            .text_panels
            .get_mut("agent")
            .unwrap()
            .jump_to_prompt(
                ScrollbackJumpDirection::Previous,
                1,
                HEIGHT - 2,
                PANEL_WIDTH,
            );
        let line = cursor_line(&manager);
        assert!(line.contains(question) && !line.contains("Alt-u"), "{line}");
    }
}

#[test]
fn a_narrow_window_shows_only_the_key() {
    let mut manager = sized_panel_with(22, &conversation());
    manager.handle_mouse_scroll("agent", -5, HEIGHT - 2, WIDTH, 0);

    let rows = screen(&manager);
    assert!(
        rows.iter().any(|row| row.contains(" ↓ Alt-d ")),
        "{rows:#?}"
    );
    assert!(!rows.iter().any(|row| row.contains("Jump to bottom")));
    assert!(!rows.iter().any(|row| row.contains("Alt-u")), "{rows:#?}");
}

#[test]
fn a_low_window_keeps_its_rows_for_the_text() {
    let mut manager = panel_with(&conversation());
    manager.handle_mouse_scroll("agent", -5, 9, WIDTH, 0);
    for height in 0..14 {
        let rows = screen_of(&manager, height).0;
        let text = rows.iter().filter(|row| row.contains("second ")).count();
        let pinned = rows.iter().any(|row| row.contains("Alt-u"));
        let banner = rows.iter().any(|row| row.contains("Alt-d"));
        assert!(!pinned || text >= 4, "{rows:#?}");
        assert!(!banner || text >= 2, "{rows:#?}");
    }
}

#[test]
fn answers_start_on_the_top_row_of_a_window_too_low_for_the_question() {
    let low = HEIGHT - PINNED_MIN_ROWS + 1;
    let mut manager = panel_with(&conversation());
    for answer in ["second 1 ", "first 1 ", "first 1 "] {
        assert!(manager.jump_in_transcript(TranscriptJump::Answer, WIDTH, low));
        let rows = screen_of(&manager, low).0;
        assert!(rows[2].contains(answer), "{rows:#?}");
    }
}

#[test]
fn a_list_in_place_of_the_transcript_has_no_overlays() {
    let mut manager = panel_with(&conversation());
    wheel(&mut manager, -5);
    assert!(manager
        .text_panels
        .get_mut("agent")
        .unwrap()
        .enter_temporary_context("Filter".to_string(), TextPanelContextOptions::default()));
    update(&mut manager, &conversation());

    let rows = screen(&manager);
    assert!(!rows.iter().any(|row| row.contains("Alt-u")), "{rows:#?}");
    assert!(!rows.iter().any(|row| row.contains("Alt-d")), "{rows:#?}");
    assert!(!manager.jump_in_transcript(TranscriptJump::Answer, WIDTH, HEIGHT));
}

#[test]
fn labels_name_the_bound_keys() {
    let mut manager = panel_with(&conversation());
    manager.set_transcript_jump_keys(TranscriptJumpKeys {
        answer: Some("F7".to_string()),
        latest: None,
    });
    wheel(&mut manager, -5);

    let rows = transcript(&manager);
    assert!(
        rows[0].trim_end_matches(['│', ' ']).ends_with("F7"),
        "{rows:#?}"
    );
    assert!(rows[9].contains(" Jump to bottom ↓ "), "{rows:#?}");
    let actions = manager.surface_actions();
    assert!(actions.iter().any(|action| action.key == "F7"));
    assert!(!actions
        .iter()
        .any(|action| action.id == "transcript-latest"));
}

#[test]
fn the_shortcut_row_leaves_text_below_to_the_banner() {
    let mut manager = panel_with(&conversation());
    wheel(&mut manager, -5);
    assert!(!screen(&manager).iter().any(|row| row.contains("more")));
}

#[test]
fn overlays_use_the_card_background_and_inverted_text() {
    for file in ["themes/red.json", "themes/red-light.json"] {
        let theme = crate::theme::parse_vscode_theme(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(file)
                .to_string_lossy(),
        )
        .unwrap();
        let mut manager = panel_with(&conversation());
        wheel(&mut manager, -5);
        let mut buffer = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
        manager.render(&mut buffer, &theme);
        let palette = text_panel_palette(&theme, &PanelConfig::default());
        let style = |(x, y): (usize, usize)| buffer.cells[y * WIDTH + x].style.clone();

        let banner = style(cell_of(&manager, "Jump to bottom"));
        assert_eq!(banner.bg, palette.primary.fg, "{file}");
        assert_eq!(banner.fg, palette.surface.bg, "{file}");
        let card = text_panel_prompt_palette(&theme, &palette, true);
        let question = style(cell_of(&manager, "What is second?"));
        assert_eq!(question.bg, card.content.surface.bg, "{file}");
    }
}
