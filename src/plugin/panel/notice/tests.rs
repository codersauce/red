use super::*;

const SCREEN: (usize, usize) = (80, 14);

fn yank(text: &str, linewise: bool) -> TextPanelYank {
    TextPanelYank {
        text: text.to_string(),
        linewise,
    }
}

fn status(label: &str, busy: bool) -> Option<TextPanelStatus> {
    Some(TextPanelStatus {
        busy,
        label: label.to_string(),
        stream: false,
    })
}

struct Fixture {
    width: usize,
    title: bool,
    prompt: bool,
    status: Option<TextPanelStatus>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            width: 40,
            title: true,
            prompt: true,
            status: None,
        }
    }
}

impl Fixture {
    fn build(self) -> PanelManager {
        let mut manager = PanelManager::default();
        manager.create_text_panel(
            "agent".to_string(),
            PanelConfig {
                side: PanelSide::Right,
                width: self.width,
                title: self.title.then(|| "Agent".to_string()),
                composer: self.prompt.then(|| TextPanelComposerConfig {
                    placeholder: "Ask".to_string(),
                    rows: 2,
                }),
                ..PanelConfig::default()
            },
        );
        manager.update_text_panel(
            "agent",
            vec![TextPanelBlock {
                id: "answer".to_string(),
                kind: TextPanelBlockKind::Agent,
                format: TextPanelBlockFormat::Plain,
                text: "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\neleven"
                    .to_string(),
            }],
            SCREEN.1 - 2,
            SCREEN.0,
        );
        manager.set_text_panel_status("agent", self.status);
        manager
    }
}

fn rows(manager: &PanelManager) -> Vec<String> {
    let theme = Theme::default();
    let mut buffer = RenderBuffer::new(SCREEN.0, SCREEN.1, &theme.style);
    manager.render(&mut buffer, &theme);
    (0..SCREEN.1)
        .map(|y| {
            (0..SCREEN.0)
                .map(|x| buffer.cells[y * SCREEN.0 + x].text.as_str())
                .collect()
        })
        .collect()
}

/// Shows a notice and returns the only row that it changed.
fn show(manager: &mut PanelManager, notice: TextPanelNotice) -> (bool, usize, String) {
    let before = rows(manager);
    let fits = manager.show_text_panel_notice("agent", notice, SCREEN, Instant::now());
    let changed = rows(manager)
        .into_iter()
        .enumerate()
        .filter(|(y, row)| *row != before[*y])
        .collect::<Vec<_>>();
    let [(y, row)] = changed.as_slice() else {
        panic!("a notice should change one row, not {changed:#?}");
    };
    (fits, *y, row.clone())
}

#[test]
fn copied_amount_uses_lines_for_several_and_the_right_singular() {
    for (selection, expected) in [
        (yank("a", false), "1 character"),
        (yank("e\u{301}👻", false), "2 characters"),
        (yank("one\ntwo\nthree", false), "3 lines"),
        (yank("one", true), "1 line"),
        (yank("one\ntwo\n", true), "2 lines"),
        (yank("\n", true), "1 line"),
    ] {
        assert_eq!(selection.describe(), expected);
    }
}

#[test]
fn notice_shares_the_status_row_when_both_fit() {
    for (busy, label) in [(false, "Worked for 51s"), (true, "Working")] {
        let mut manager = Fixture {
            status: status(label, busy),
            ..Fixture::default()
        }
        .build();

        let (fits, _, row) = show(&mut manager, TextPanelNotice::copied("3 lines"));

        assert!(fits);
        assert!(row.contains(label), "{row:?}");
        assert!(row.ends_with("  Copied 3 lines "), "{row:?}");
    }
}

#[test]
fn notice_covers_the_status_in_a_narrow_panel_until_it_goes_away() {
    let mut manager = Fixture {
        width: 26,
        status: status("Worked for 51s", false),
        ..Fixture::default()
    }
    .build();
    let before = rows(&manager);

    let (fits, _, row) = show(&mut manager, TextPanelNotice::copied("conversation"));

    assert!(fits);
    assert!(row.ends_with(" Copied conversation "), "{row:?}");
    assert!(!row.contains("Worked"), "{row:?}");
    assert!(manager.poll_text_panel_notice(Instant::now() + NOTICE_DURATION));
    assert_eq!(rows(&manager), before);
}

#[test]
fn notice_without_a_status_goes_on_the_separator() {
    for (prompt, separator_above) in [(true, "Ask"), (false, "one")] {
        let mut manager = Fixture {
            prompt,
            ..Fixture::default()
        }
        .build();
        manager
            .text_panels
            .get_mut("agent")
            .unwrap()
            .scroll_to_top();

        let (fits, y, row) = show(&mut manager, TextPanelNotice::copied("answer"));

        assert!(fits);
        assert!(row.ends_with("─ Copied answer ─"), "{row:?}");
        assert!(rows(&manager)[y + 1].contains(separator_above));
    }
}

#[test]
fn a_cut_notice_reports_that_it_needs_the_message_row_too() {
    let mut manager = Fixture::default().build();

    let (fits, _, row) = show(
        &mut manager,
        TextPanelNotice::failed("clipboard: copy exceeds the limit;\ntext kept"),
    );

    assert!(!fits);
    assert!(row.contains("clipboard: copy exceeds"), "{row:?}");
    assert!(row.ends_with("… ─"), "{row:?}");
}

#[test]
fn a_panel_without_room_or_out_of_sight_shows_no_notice() {
    let mut bare = Fixture {
        title: false,
        prompt: false,
        ..Fixture::default()
    }
    .build();
    let mut hidden = Fixture::default().build();
    hidden.set_panel_visible("agent", false);

    for manager in [&mut bare, &mut hidden] {
        let before = rows(manager);
        let now = Instant::now();
        let copied = TextPanelNotice::copied("answer");
        assert!(!manager.show_text_panel_notice("agent", copied, SCREEN, now));
        assert_eq!(rows(manager), before);
        assert!(!manager.poll_text_panel_notice(now + NOTICE_DURATION));
    }
}

#[test]
fn notice_lasts_three_seconds_or_until_a_key_after_its_first_second() {
    let shown_at = Instant::now();
    let after = |millis| shown_at + Duration::from_millis(millis);
    // The time of a key press, if any, and the time at which the notice goes away.
    for (key, end) in [
        (None, 3000),
        (Some(0), 1000),
        (Some(400), 1000),
        (Some(1500), 1500),
        (Some(2999), 2999),
    ] {
        let mut manager = Fixture::default().build();
        let copied = TextPanelNotice::copied("answer");
        manager.show_text_panel_notice("agent", copied, SCREEN, shown_at);
        if let Some(key) = key {
            manager.dismiss_text_panel_notice(after(key));
        }

        assert!(!manager.poll_text_panel_notice(after(end - 1)), "{key:?}");
        assert!(manager.poll_text_panel_notice(after(end)), "{key:?}");
        assert!(!manager.poll_text_panel_notice(after(end)), "{key:?}");
    }
}
