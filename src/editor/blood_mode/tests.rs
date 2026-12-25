use super::*;
use crate::{buffer::Buffer, config::Config, lsp::LspManager};
use unicode_segmentation::UnicodeSegmentation;

const PAGE: Style = Style {
    fg: Some(rgb(200, 200, 200)),
    bg: Some(rgb(20, 20, 40)),
    bold: false,
    italic: false,
    underline: false,
};
const BLOOD_PAGE: Style = Style {
    fg: Some(rgb(230, 220, 220)),
    bg: Some(INK),
    bold: false,
    italic: false,
    underline: false,
};

/// Has wide characters from below and above the CJK blocks.
const LINE: &str = "let 漢字 = pour(\"❤️ ⚡ ©️ 🩸\");";

fn page(style: &Style) -> RenderBuffer {
    let mut buffer = RenderBuffer::new(60, 20, style);
    for row in 0..18 {
        buffer.set_text(4, row, LINE, style);
    }
    buffer
}

/// Runs a whole motion at `fps` and hands every composed frame to `check`.
fn play(returning: bool, fps: f32, mut check: impl FnMut(&Motion)) -> Motion {
    let (before, live) = (page(&PAGE), page(&BLOOD_PAGE));
    let start = Instant::now();
    let mut motion = Motion::new(before, PAGE, (30, 6), returning, start);
    for frame in 1.. {
        let now = start + Duration::from_secs_f32(frame as f32 / fps);
        if motion.is_over(now) {
            break;
        }
        motion.advance(&live, now);
        motion.compose(&live, &BLOOD_PAGE, None);
        check(&motion);
    }
    motion
}

#[test]
fn words_are_never_replaced_by_blood() {
    let live = page(&BLOOD_PAGE);
    let mut words = vec![false; live.width];
    let mut column = 4;
    for grapheme in LINE.graphemes(true) {
        let end = column + display_width(grapheme);
        words[column..end].fill(grapheme != " ");
        column = end;
    }
    assert_eq!(display_width("❤️⚡©️🩸"), 8);
    for returning in [false, true] {
        let mut painted = 0;
        play(returning, 30.0, |motion| {
            for (index, (shown, real)) in motion.frame.cells.iter().zip(&live.cells).enumerate() {
                if index / live.width < 18 && words[index % live.width] {
                    assert_eq!(shown.text, real.text);
                } else if shown.text != real.text {
                    assert!(BLOCKS.contains(&shown.c));
                    painted += 1;
                }
            }
        });
        assert!(painted > 1000, "returning {returning}: {painted}");
    }
}

#[test]
fn blood_reaches_every_cell_and_then_leaves() {
    for (returning, fps) in [(false, 60.0), (false, 15.0), (true, 60.0)] {
        let motion = play(returning, fps, |_| {});
        assert!(motion.reached.iter().all(|at| *at < motion.clock));
        if let Flow::Spill(fluid) = &motion.flow {
            assert!(motion.poured > 100);
            assert!(fluid.beads.len() < motion.poured / 10);
        }
    }
}

#[test]
fn a_slow_terminal_cannot_keep_the_blood_forever() {
    let start = Instant::now();
    let motion = Motion::new(page(&PAGE), PAGE, (0, 0), false, start);
    assert!(!motion.is_over(start + Duration::from_secs(1)));
    assert!(motion.is_over(start + GIVE_UP + Duration::from_millis(1)));
}

#[test]
fn text_typed_during_a_spill_shows_at_once() {
    let start = Instant::now();
    let mut before = page(&PAGE);
    before.cells[17 * 60 + 4].style.bg = Some(CLOT);
    let mut motion = Motion::new(before, PAGE, (30, 6), false, start);
    let mut live = page(&BLOOD_PAGE);
    live.set_text(4, 17, "x", &BLOOD_PAGE);
    motion.advance(&live, start + Duration::from_millis(50));
    motion.compose(&live, &BLOOD_PAGE, None);
    let cell = &motion.frame.cells[17 * live.width + 4];
    assert_eq!(cell.text, "x");
    // Blood is still far away, so new text belongs to the old page.
    assert_eq!((cell.style.fg, cell.style.bg), (PAGE.fg, PAGE.bg));
}

#[test]
fn the_cursor_shows_where_blood_has_not_been_yet() {
    let start = Instant::now();
    let mut motion = Motion::new(page(&PAGE), PAGE, (30, 6), false, start);
    let mut live = page(&BLOOD_PAGE);
    let index = 17 * live.width + 4;
    live.cells[index].style.bg = Some(BLOOD);
    motion.advance(&live, start + Duration::from_millis(50));
    motion.compose(&live, &BLOOD_PAGE, Some((4, 17)));
    assert_eq!(motion.frame.cells[index], live.cells[index]);
    assert_eq!(motion.frame.cells[index + 1].style.bg, PAGE.bg);
}

#[test]
fn quarters_keep_the_two_colors_that_differ_most() {
    let (block, ink, paper) = quarters(&[BLOOD, INK, INK, INK]);
    assert_eq!((block, ink, paper), ('▘', BLOOD, INK));
    let (block, ink, paper) = quarters(&[INK, INK, BLOOD, BLOOD]);
    assert_eq!((block, ink, paper), ('▀', INK, BLOOD));
    assert_eq!(quarters(&[BLOOD; 4]).0, ' ');
}

fn editor() -> Editor {
    let config = Config {
        theme: "red.json".into(),
        ..Config::default()
    };
    let lsp = Box::new(LspManager::new(config.lsp.clone()));
    let theme = crate::theme::load("red.json", std::path::Path::new("")).unwrap();
    let buffer = Buffer::new(None, "let blood = \"red\";\n".into());
    let mut editor = Editor::with_size(lsp, 60, 20, config, theme, vec![buffer]).unwrap();
    editor.test_disable_terminal_output();
    editor
}

#[test]
fn using_blood_twice_gives_the_first_theme_back() {
    let mut editor = editor();
    let mut buffer = RenderBuffer::new(60, 20, &Style::default());
    editor.render(&mut buffer).unwrap();
    let first = editor.theme.clone();

    assert_eq!(editor.toggle_blood_mode().unwrap(), "blood.json");
    assert!(editor.wears_blood());
    assert_eq!(editor.theme.name, "blood");
    // The choice is for this session, and only a terminal shows the spill.
    assert_eq!(editor.committed_theme, "red.json");
    assert!(!editor.blood_is_moving());

    assert_eq!(editor.toggle_blood_mode().unwrap(), "red.json");
    assert!(!editor.wears_blood());
    assert_eq!(editor.theme, first);
}

#[test]
fn choosing_another_theme_ends_blood_mode() {
    let mut editor = editor();
    editor.toggle_blood_mode().unwrap();
    editor.apply_theme("latte.json").unwrap();
    assert!(!editor.wears_blood());
    // The next one spills again and returns to the theme chosen last.
    let chosen = editor.theme.clone();
    editor.toggle_blood_mode().unwrap();
    assert!(editor.wears_blood());
    editor.toggle_blood_mode().unwrap();
    assert_eq!(editor.theme, chosen);
}

#[test]
fn a_cancelled_theme_preview_keeps_the_way_back() {
    let mut editor = editor();
    let first = editor.theme.clone();
    editor.toggle_blood_mode().unwrap();

    editor.theme_preview_base = Some(editor.theme.clone());
    editor.apply_theme("latte.json").unwrap();
    assert!(editor.restore_theme_preview());

    assert!(editor.wears_blood());
    editor.toggle_blood_mode().unwrap();
    assert_eq!(editor.theme, first);
}
