use super::{fluid::Drop, *};
use crate::{
    buffer::Buffer,
    config::{Config, MarkdownImagesMode},
    lsp::{Diagnostic, LspManager},
};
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

mod first;

fn page(style: &Style) -> RenderBuffer {
    let mut buffer = RenderBuffer::new(60, 20, style);
    for row in 0..18 {
        buffer.set_text(4, row, LINE, style);
    }
    buffer
}

fn spill(before: RenderBuffer, now: Instant) -> Motion {
    let blood = Blood::spill(before.width, before.height, (30, 6), now);
    Motion::new(blood, before, PAGE)
}

/// Runs a whole motion at `fps` and hands every composed frame to `check`.
fn play(returning: bool, calm: bool, fps: f32, mut check: impl FnMut(&Motion)) -> Motion {
    let (before, live) = (page(&PAGE), page(&BLOOD_PAGE));
    let start = Instant::now();
    let blood = if returning {
        let mut solid = Vec::new();
        glyphs(&before, &mut solid);
        Blood::drain(before.width, before.height, &solid, (30, 6), start)
    } else {
        Blood::spill(before.width, before.height, (30, 6), start)
    };
    let blood = if calm { blood.calm() } else { blood };
    let mut motion = Motion::new(blood, before, PAGE);
    for frame in 1.. {
        let now = start + Duration::from_secs_f32(frame as f32 / fps);
        if motion.blood.is_over(now) {
            break;
        }
        motion.advance(&live, now);
        motion.compose(&live, &BLOOD_PAGE, &[]);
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
    for (returning, calm) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut painted = 0;
        play(returning, calm, 30.0, |motion| {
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
    for (returning, fps, calm) in [
        (false, 60.0, false),
        (false, 15.0, false),
        (true, 60.0, false),
        (false, 60.0, true),
        (true, 15.0, true),
    ] {
        let motion = play(returning, calm, fps, |_| {});
        let cells = motion.frame.cells.len();
        assert!((0..cells).all(|cell| motion.blood.since(cell) > 0.0));
        // Almost everything has dried up by then.
        let mut left = 0;
        motion.blood.drops(|_| left += 1);
        assert!(left < 40, "returning {returning}: {left}");
    }
}

#[test]
fn a_slow_terminal_cannot_keep_the_blood_forever() {
    let start = Instant::now();
    let motion = spill(page(&PAGE), start);
    assert!(!motion.blood.is_over(start + Duration::from_secs(1)));
    assert!(motion
        .blood
        .is_over(start + flow::GIVE_UP + Duration::from_millis(1)));
}

#[test]
fn text_typed_during_a_spill_shows_at_once() {
    let start = Instant::now();
    let mut before = page(&PAGE);
    before.cells[17 * 60 + 4].style.bg = Some(CLOT);
    let mut motion = spill(before, start);
    let mut live = page(&BLOOD_PAGE);
    live.set_text(4, 17, "x", &BLOOD_PAGE);
    motion.advance(&live, start + Duration::from_millis(50));
    motion.compose(&live, &BLOOD_PAGE, &[]);
    let cell = &motion.frame.cells[17 * live.width + 4];
    assert_eq!(cell.text, "x");
    // Blood is still far away, so new text belongs to the old page.
    assert_eq!((cell.style.fg, cell.style.bg), (PAGE.fg, PAGE.bg));
}

#[test]
fn text_typed_between_two_steps_shows_through_blood() {
    let start = Instant::now();
    let mut motion = spill(page(&PAGE), start);
    let mut live = page(&BLOOD_PAGE);
    let mut now = start;
    let index = loop {
        now += Duration::from_millis(33);
        assert!(!motion.blood.is_over(now));
        motion.advance(&live, now);
        motion.compose(&live, &BLOOD_PAGE, &[]);
        let mut cells = motion.frame.cells.iter().zip(&live.cells);
        if let Some(index) = cells.position(|(shown, real)| shown.text != real.text) {
            break index;
        }
    };
    // No step is due yet, but the frame already has the new text.
    live.set_text(index % live.width, index / live.width, "x", &BLOOD_PAGE);
    motion.advance(&live, now);
    motion.compose(&live, &BLOOD_PAGE, &[]);
    assert_eq!(motion.frame.cells[index].text, "x");
}

#[test]
fn the_cursor_shows_where_blood_has_not_been_yet() {
    let start = Instant::now();
    let mut motion = spill(page(&PAGE), start);
    let mut live = page(&BLOOD_PAGE);
    let index = 17 * live.width + 4;
    live.cells[index].style.bg = Some(BLOOD);
    motion.advance(&live, start + Duration::from_millis(50));
    let cursor = ScreenRect {
        x: 4,
        y: 17,
        width: 1,
        height: 1,
    };
    motion.compose(&live, &BLOOD_PAGE, &[cursor]);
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
    editor.blood.remote = Remote(false);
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

/// Collects what the editor sends to the terminal.
#[derive(Clone, Default)]
struct Sent(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Sent {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sent {
    /// How often a picture was sent or placed since the last call.
    fn pictures(&self) -> usize {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        let text = String::from_utf8_lossy(&bytes);
        ["_Ga=p,", "]1337;File=", "\u{1b}P0;1;0q"]
            .iter()
            .map(|start| text.matches(start).count())
            .sum()
    }
}

/// An editor whose terminal shows a picture between two lines.
fn editor_with_a_picture(
    dir: &std::path::Path,
    mode: MarkdownImagesMode,
    in_tmux: bool,
) -> (Editor, RenderBuffer, Sent) {
    image::RgbaImage::from_pixel(100, 100, image::Rgba([220, 20, 20, 255]))
        .save(dir.join("red.png"))
        .unwrap();
    let mut editor = editor();
    editor.config.markdown_images = mode;
    let notes = dir.join("notes.md").display().to_string();
    let text = "before\n![red](red.png)\nafter\n".to_string();
    *editor.current_buffer_mut() = Buffer::new(Some(notes), text);
    let sent = Sent::default();
    editor.stdout = std::io::BufWriter::new(Box::new(sent.clone()));
    if in_tmux {
        editor.images.borrow_mut().terminal = crate::images::TerminalGraphics::inside_tmux();
    }
    let mut buffer = RenderBuffer::new(60, 20, &Style::default());
    editor.render(&mut buffer).unwrap();
    editor.images.borrow_mut().store.finish_loading();
    editor.render(&mut buffer).unwrap();
    (editor, buffer, sent)
}

/// Draws the next frame of a motion as if a thirtieth of a second had passed.
fn next_frame(editor: &mut Editor, buffer: &mut RenderBuffer) {
    let motion = editor.blood.motion.as_mut().unwrap();
    let passed = Duration::from_millis(33);
    motion.blood.rewind(passed);
    motion.last_frame = None;
    editor.service_blood(buffer).unwrap();
}

#[test]
fn pictures_stay_whole_while_blood_moves() {
    use MarkdownImagesMode::{Iterm2, Kitty, Sixel};
    let dir = tempfile::tempdir().unwrap();
    // Without output, the editor still knows where the picture would go.
    let (editor, _, _) = editor_with_a_picture(dir.path(), Kitty, false);
    let pictures = editor.images.borrow().frame.native_images();
    let [picture] = &pictures[..] else {
        panic!("{} pictures", pictures.len());
    };
    let (left, top) = (picture.origin.0 as usize, picture.origin.1 as usize);
    let (cols, rows) = (picture.size.0 as usize, picture.size.1 as usize);
    assert!(cols > 4 && rows > 4, "{cols}x{rows}");

    for (mode, in_tmux) in [
        (Kitty, false),
        (Kitty, true),
        (Iterm2, false),
        (Sixel, false),
    ] {
        let (mut editor, mut buffer, sent) = editor_with_a_picture(dir.path(), mode, in_tmux);
        editor.terminal_output_enabled = true;
        editor.force_full_redraw = true;
        editor.render(&mut buffer).unwrap();
        assert!(sent.pictures() > 0, "{mode:?}");

        for returning in [false, true] {
            let case = format!("{mode:?}, in tmux: {in_tmux}, returning: {returning}");
            editor.toggle_blood_mode().unwrap();
            editor.render(&mut buffer).unwrap();
            assert_eq!(sent.pictures(), 1, "{case}: with the new theme");
            let mut painted = 0;
            while editor.blood_is_moving() {
                next_frame(&mut editor, &mut buffer);
                let shown = editor.previous_render_buffer.as_ref().unwrap();
                for y in top..top + rows {
                    let row = y * buffer.width + left;
                    assert!(
                        shown.cells[row..row + cols] == buffer.cells[row..row + cols],
                        "{case}: blood on row {y} of the picture"
                    );
                }
                painted += shown
                    .cells
                    .iter()
                    .zip(&buffer.cells)
                    .filter(|(a, b)| a != b)
                    .count();
            }
            assert!(painted > 1000, "{case}: {painted}");
            assert_eq!(sent.pictures(), 0, "{case}: nothing damaged the picture");
        }
    }
}

#[test]
fn a_full_redraw_during_a_spill_sends_pictures_again() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer, sent) =
        editor_with_a_picture(dir.path(), MarkdownImagesMode::Sixel, false);
    editor.terminal_output_enabled = true;
    editor.toggle_blood_mode().unwrap();
    editor.render(&mut buffer).unwrap();
    next_frame(&mut editor, &mut buffer);
    sent.pictures();

    // Every cell is written again, so the picture has to follow.
    editor.force_full_redraw = true;
    next_frame(&mut editor, &mut buffer);
    assert!(!editor.force_full_redraw);
    assert_eq!(sent.pictures(), 1);
}

#[test]
fn a_cursor_move_during_a_spill_draws_the_whole_frame() {
    let mut editor = editor();
    editor.terminal_output_enabled = true;
    let mut buffer = RenderBuffer::new(60, 20, &Style::default());
    editor.render(&mut buffer).unwrap();
    assert!(editor.can_render_cursor_motion_delta());

    editor.toggle_blood_mode().unwrap();
    editor.render(&mut buffer).unwrap();
    while editor.blood_is_moving() {
        // Writing only the cursor's rows would show them without blood.
        assert!(!editor.can_render_cursor_motion_delta());
        next_frame(&mut editor, &mut buffer);
    }
    assert!(editor.can_render_cursor_motion_delta());
}

const PAGE_OF_CODE: &str = "fn main() {\n    let one = 1;\n    let two = 2;\n}\n\nend\n";

/// An editor in blood mode, after the spill, that draws to a terminal nobody sees.
fn bleeding_editor() -> (Editor, RenderBuffer) {
    let mut editor = editor();
    *editor.current_buffer_mut() = Buffer::new(None, PAGE_OF_CODE.into());
    editor.stdout = std::io::BufWriter::new(Box::new(std::io::sink()));
    editor.terminal_output_enabled = true;
    editor.toggle_blood_mode().unwrap();
    let mut buffer = RenderBuffer::new(60, 20, &Style::default());
    editor.blood.motion = None;
    editor.render(&mut buffer).unwrap();
    editor.service_blood(&mut buffer).unwrap();
    assert!(!editor.blood_is_moving());
    (editor, buffer)
}

fn cut(editor: &mut Editor, start: (usize, usize), end: (usize, usize)) {
    let at = |(line, character)| crate::undo::TextPosition::new(line, character);
    editor.delete_text_range(crate::undo::TextRange::new(at(start), at(end)), "cut");
}

#[test]
fn a_deleted_line_falls_apart_without_covering_the_text() {
    for calm in [false, true] {
        let (mut editor, mut buffer) = bleeding_editor();
        editor.config.calm_blood = calm;
        cut(&mut editor, (1, 0), (2, 0));
        let blood = &editor.blood.motion.as_ref().unwrap().blood;
        let gone: String = blood.letters().iter().map(|l| l.glyph.as_str()).collect();
        assert_eq!(gone, "letone=1;");

        editor.render(&mut buffer).unwrap();
        let (mut frames, mut letters, mut stains) = (0, 0, 0);
        while editor.blood_is_moving() {
            next_frame(&mut editor, &mut buffer);
            let shown = editor.previous_render_buffer.as_ref().unwrap();
            for (index, (shown, real)) in shown.cells.iter().zip(&buffer.cells).enumerate() {
                if shown == real {
                    continue;
                }
                if real.text != " " {
                    assert_eq!(shown.text, real.text);
                    let (fg, bg) = resolve_cell_colors(&shown.style, &editor.theme.style);
                    assert!(crate::color::contrast_ratio(fg, bg) > 4.4);
                } else if shown.text != real.text {
                    if BLOCKS.contains(&shown.c) {
                        stains += 1;
                    } else {
                        assert!(gone.contains(&shown.text));
                        // A letter beside a word would become a part of it.
                        let row = &buffer.cells[index / 60 * 60..][..60];
                        let column = index % 60;
                        let near = &row[column.saturating_sub(2)..(column + 3).min(60)];
                        assert!(near.iter().all(|cell| cell.text == " "));
                        letters += 1;
                    }
                }
            }
            frames += 1;
            assert!(frames < 220);
        }
        assert!(letters > 20 && stains > 100, "{letters} {stains}");
        // Drawing ends together with the blood.
        let blood = &editor.blood;
        assert!(blood.motion.is_none() && blood.passed_on.is_empty());
        // Nothing is left behind.
        let shown = editor.previous_render_buffer.as_ref().unwrap();
        assert!(shown.cells == buffer.cells);
    }
}

#[test]
fn only_text_that_really_goes_away_bleeds() {
    let bleeds = |edit: fn(&mut Editor)| {
        let (mut editor, _) = bleeding_editor();
        edit(&mut editor);
        editor.blood_is_moving()
    };
    assert!(bleeds(|e| cut(e, (1, 4), (1, 7))));
    assert!(bleeds(|e| cut(e, (1, 4), (1, 5))));
    // Blank space, one letter while typing, replaced text and a word that is not seen.
    assert!(!bleeds(|e| cut(e, (1, 0), (1, 4))));
    assert!(!bleeds(|e| {
        e.mode = crate::editing::Mode::Insert;
        cut(e, (1, 4), (1, 5));
    }));
    assert!(!bleeds(|e| {
        let at = |character| crate::undo::TextPosition::new(1, character);
        e.begin_transaction("replace");
        e.replace_range(crate::undo::TextRange::new(at(4), at(7)), "var");
    }));
    assert!(!bleeds(|e| {
        e.config.agent.reduced_motion = true;
        cut(e, (1, 4), (1, 7));
    }));
    assert!(!bleeds(|e| {
        e.toggle_blood_mode().unwrap();
        e.blood.motion = None;
        cut(e, (1, 4), (1, 7));
    }));
}

#[test]
fn moments_stay_in_their_window_and_out_of_a_spill() {
    let (mut editor, mut buffer) = bleeding_editor();
    cut(&mut editor, (0, 0), (3, 0));
    let area = editor.blood.motion.as_ref().unwrap().area.unwrap();
    editor.render(&mut buffer).unwrap();
    while editor.blood_is_moving() {
        next_frame(&mut editor, &mut buffer);
        let shown = editor.previous_render_buffer.as_ref().unwrap();
        for (index, (shown, real)) in shown.cells.iter().zip(&buffer.cells).enumerate() {
            if !area.contains(index % buffer.width, index / buffer.width) {
                assert!(shown == real);
            }
        }
    }

    editor.toggle_blood_mode().unwrap();
    editor.toggle_blood_mode().unwrap();
    cut(&mut editor, (0, 0), (1, 0));
    let motion = editor.blood.motion.as_ref().unwrap();
    assert!(motion.area.is_none() && motion.blood.letters().is_empty());
}

#[test]
fn errors_bleed_when_they_appear_and_heal_when_they_go() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.rs").display().to_string();
    let (mut editor, mut buffer) = bleeding_editor();
    *editor.current_buffer_mut() = Buffer::new(Some(file), PAGE_OF_CODE.into());
    editor.render(&mut buffer).unwrap();
    editor.service_blood(&mut buffer).unwrap();

    let uri = editor.current_buffer().uri().unwrap().unwrap();
    let error: Diagnostic = serde_json::from_value(serde_json::json!({
        "range": {"start": {"line": 1, "character": 8}, "end": {"line": 1, "character": 11}},
        "severity": 1, "message": "no such name"
    }))
    .unwrap();
    let report = |editor: &mut Editor, errors: &[Diagnostic]| {
        let kind = crate::editor::diagnostics::DiagnosticReportKind::Push;
        editor.update_diagnostics(Some(&uri), errors, kind);
    };
    let settle = |editor: &mut Editor| {
        let changed = editor.blood.watch.changed.as_mut();
        *changed.unwrap() -= Duration::from_secs(1);
        editor.watch_errors();
    };

    // The server can still take a new report back.
    report(&mut editor, std::slice::from_ref(&error));
    editor.watch_errors();
    assert!(!editor.blood_is_moving());
    // Nobody wants to be told about half a word.
    editor.mode = crate::editing::Mode::Insert;
    settle(&mut editor);
    assert!(!editor.blood_is_moving());
    editor.mode = crate::editing::Mode::Normal;
    editor.watch_errors();
    assert!(editor.blood_is_moving());

    editor.blood.motion = None;
    report(&mut editor, std::slice::from_ref(&error));
    settle(&mut editor);
    assert!(!editor.blood_is_moving(), "the same error is no news");
    report(&mut editor, &[]);
    settle(&mut editor);
    assert!(editor.blood_is_moving());
}

#[test]
fn holding_a_delete_key_keeps_one_small_puddle() {
    for calm in [false, true] {
        let (mut editor, mut buffer) = bleeding_editor();
        editor.config.calm_blood = calm;
        let line = "    let blood = pump(heart, 96);\n";
        *editor.current_buffer_mut() = Buffer::new(None, line.repeat(300));
        editor.render(&mut buffer).unwrap();
        for left in (1..=300).rev() {
            cut(&mut editor, (0, 0), (1, 0));
            editor.render(&mut buffer).unwrap();
            next_frame(&mut editor, &mut buffer);
            let blood = &editor.blood.motion.as_ref().unwrap().blood;
            assert!(blood.letters().len() <= flow::MAX_LETTERS);
            let mut drops = 0;
            blood.drops(|_| drops += 1);
            assert!(drops <= if calm { 200 } else { 900 }, "{drops}");
            assert_eq!(editor.current_buffer().len(), left - 1);
        }
    }
}

#[test]
fn a_second_window_of_the_same_file_stays_clean() {
    let (mut editor, mut buffer) = bleeding_editor();
    editor.window_manager.split_vertical(0);
    editor.render(&mut buffer).unwrap();
    let gone = editor.moment_area();
    assert!(gone.width < 40);
    cut(&mut editor, (1, 0), (2, 0));
    editor.render(&mut buffer).unwrap();
    let mut painted = 0;
    while editor.blood_is_moving() {
        next_frame(&mut editor, &mut buffer);
        let shown = editor.previous_render_buffer.as_ref().unwrap();
        for (index, (shown, real)) in shown.cells.iter().zip(&buffer.cells).enumerate() {
            if gone.contains(index % 60, index / 60) {
                painted += usize::from(shown != real);
            } else {
                assert!(shown == real);
            }
        }
    }
    assert!(painted > 50, "{painted}");
}

#[test]
fn a_window_gets_told_what_bleeds() {
    let mut editor = editor();
    *editor.current_buffer_mut() = Buffer::new(None, PAGE_OF_CODE.into());
    editor.native_window = true;
    let mut buffer = RenderBuffer::new(60, 20, &Style::default());
    editor.render(&mut buffer).unwrap();
    editor.toggle_blood_mode().unwrap();
    assert!(!editor.blood_is_moving(), "a window paints its own blood");
    assert!(matches!(
        editor.take_bleeding().as_slice(),
        [Bleeding::Spill(_)]
    ));
    assert!(editor.take_bleeding().is_empty());

    editor.render(&mut buffer).unwrap();
    // Like a macro that saves many times before the window hears of it.
    for _ in 0..40 {
        editor.bleed_saved();
    }
    let waiting = editor.take_bleeding();
    assert_eq!(waiting.len(), 16);
    let Some(Bleeding::Moment { pane, .. }) = waiting.first() else {
        panic!("{waiting:?}");
    };
    assert_eq!(editor.bleeds_in(), Some(*pane));
    assert!(waiting.iter().all(|event| matches!(
        event,
        Bleeding::Moment {
            moment: Moment::Saved(..),
            ..
        }
    )));

    editor.toggle_blood_mode().unwrap();
    assert!(matches!(
        editor.take_bleeding().as_slice(),
        [Bleeding::Drain(_)]
    ));
    assert_eq!(editor.bleeds_in(), None);
    editor.bleed_saved();
    editor.config.agent.reduced_motion = true;
    editor.toggle_blood_mode().unwrap();
    editor.bleed_saved();
    assert!(editor.take_bleeding().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn an_idle_window_hears_of_blood_once() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.rs").display().to_string();
    let mut editor = editor();
    *editor.current_buffer_mut() = Buffer::new(Some(file), PAGE_OF_CODE.into());
    let uri = editor.current_buffer().uri().unwrap().unwrap();
    let mut core = crate::editor::DetachedEditorCore::embedded(editor)
        .await
        .unwrap();
    core.editor.toggle_blood_mode().unwrap();
    core.editor.render(&mut core.render_buffer).unwrap();
    // Nobody presses a key in this test. Only the background work goes on.
    let mut quiet = 0;
    while quiet < 20 {
        quiet = match core.tick().await.unwrap() {
            Some(_) => 0,
            None => quiet + 1,
        };
        core.take_bleeding();
    }

    let error: Diagnostic = serde_json::from_value(serde_json::json!({
        "range": {"start": {"line": 1, "character": 8}, "end": {"line": 1, "character": 11}},
        "severity": 1, "message": "no such name"
    }))
    .unwrap();
    let report = |core: &mut crate::editor::DetachedEditorCore, errors: &[Diagnostic]| {
        let kind = crate::editor::diagnostics::DiagnosticReportKind::Push;
        core.editor.update_diagnostics(Some(&uri), errors, kind);
    };
    for step in ["error", "fixed", "saved", "drain"] {
        match step {
            "error" => report(&mut core, std::slice::from_ref(&error)),
            "fixed" => report(&mut core, &[]),
            "saved" => core.editor.bleed_saved(),
            _ => drop(core.editor.toggle_blood_mode().unwrap()),
        }
        // Whatever else the change draws comes before the error has settled.
        if matches!(step, "error" | "fixed") {
            while core.tick().await.unwrap().is_some() {
                assert!(core.take_bleeding().is_empty(), "{step}");
            }
            let changed = core.editor.blood.watch.changed.as_mut();
            *changed.unwrap() -= Duration::from_secs(1);
        }
        let mut heard = Vec::new();
        for _ in 0..50 {
            // Like the window, which only looks when something is published.
            if core.tick().await.unwrap().is_some() {
                heard.push(core.take_bleeding());
            }
        }
        assert_eq!(heard.len(), 1, "{step}: {heard:?}");
        let expected = match heard[0].as_slice() {
            [Bleeding::Moment { moment, .. }] => match moment {
                Moment::Error(..) => "error",
                Moment::Fixed(..) => "fixed",
                Moment::Saved(..) => "saved",
                Moment::Cut(_) => "cut",
            },
            [Bleeding::Drain(_)] => "drain",
            _ => "something else",
        };
        assert_eq!(expected, step);
    }
}

const WHITE_PAGE: Style = Style {
    fg: Some(rgb(40, 38, 40)),
    bg: Some(rgb(251, 248, 247)),
    bold: false,
    italic: false,
    underline: false,
};

/// The composed frame with a color for each quarter of a cell.
fn picture(frame: &RenderBuffer, style: &Style) -> Vec<[u8; 3]> {
    let mut picture = vec![[0; 3]; frame.cells.len() * 4];
    for (index, cell) in frame.cells.iter().enumerate() {
        let (ink, paper) = resolve_cell_colors(&cell.style, style);
        let filled = BLOCKS.iter().position(|block| *block == cell.c);
        for quarter in 0..4 {
            let x = index % frame.width * 2 + quarter % 2;
            let y = index / frame.width * 2 + quarter / 2;
            let color = match filled {
                Some(filled) if filled & (1 << quarter) != 0 => ink,
                _ => paper,
            };
            picture[y * frame.width * 2 + x] = channels(color).map(|channel| channel as u8);
        }
    }
    picture
}

/// Counts the flashes of a whole motion. `cuts` are the pictures at which `rows` lines
/// of text are deleted.
fn flashes(mut motion: Motion, live: &RenderBuffer, style: &Style, cuts: &[usize], rows: usize) {
    let start = Instant::now();
    let mut meter = flashes::Flashes::new(live.width * 2, live.height * 2);
    meter.frame(&picture(&motion.before, &motion.before_style));
    for frame in 0.. {
        let now = start + Duration::from_secs_f32(frame as f32 / flashes::RATE as f32);
        motion.turn_back(live, style, now);
        if cuts.contains(&frame) {
            let cells = (0..rows).flat_map(|row| (4..44).map(move |column| (column, 6 + row)));
            let letters = cells.map(|(column, row)| (column, row, "x".to_string()));
            motion.blood.add(Moment::Cut(letters.collect()), now);
        }
        if motion.blood.is_over(now) && frame > 0 {
            break;
        }
        motion.advance(live, now);
        motion.compose(live, style, &[]);
        meter.frame(&picture(&motion.frame, style));
    }
    meter.frame(&picture(live, style));
    let worst = meter.worst;
    assert!(worst.flashes >= 1.0, "nothing happened");
    // A quarter is what WCAG 2.2 allows.
    assert!(worst.share < 0.15, "{worst:?}");
}

/// Text in `style` on a screen of this size.
fn screen((width, height): (usize, usize), style: &Style) -> RenderBuffer {
    let mut buffer = RenderBuffer::new(width, height, style);
    for row in (0..height - 2).filter(|row| row % 5 != 4) {
        buffer.set_text(4 + row % 3 * 4, row, LINE, style);
    }
    buffer
}

#[test]
fn calm_blood_does_not_flicker_on_its_way() {
    std::thread::scope(|scope| {
        for size in [(60, 20), (110, 36)] {
            for paper in [&PAGE, &WHITE_PAGE] {
                let (old, blood) = (screen(size, paper), screen(size, &BLOOD_PAGE));
                let wound = (size.0 / 4, size.1 / 3);
                let mut solid = Vec::new();
                glyphs(&old, &mut solid);
                let now = Instant::now();
                let drain = Blood::drain(size.0, size.1, &solid, wound, now);
                let drain = Motion::new(drain.calm(), blood.clone(), BLOOD_PAGE);
                let spill = Blood::spill(size.0, size.1, wound, now);
                let spill = Motion::new(spill.calm(), old.clone(), paper.clone());
                scope.spawn(move || flashes(drain, &old, paper, &[], 0));
                scope.spawn(move || flashes(spill, &blood, &BLOOD_PAGE, &[], 0));
            }
        }
    });
}

#[test]
fn a_first_file_does_not_flicker_on_the_whole_way_there_and_back() {
    std::thread::scope(|scope| {
        for size in [(60, 20), (110, 36)] {
            for paper in [&PAGE, &WHITE_PAGE] {
                let page = screen(size, paper);
                let wound = (size.0 / 4, size.1 / 3);
                let visit = Blood::visit(size.0, size.1, wound, Instant::now());
                let visit = Motion::new(visit.calm(), page.clone(), paper.clone());
                scope.spawn(move || flashes(visit, &page, paper, &[], 0));
            }
        }
    });
}

#[test]
fn calm_blood_does_not_flicker_when_deleting_again_and_again() {
    let held: Vec<_> = (0..80).step_by(4).collect();
    let paragraphs = [0, 20, 40, 60, 80, 100];
    std::thread::scope(|scope| {
        for size in [(60, 20), (110, 36)] {
            for (cuts, rows) in [(&held[..], 1), (&paragraphs[..], 8)] {
                let live = screen(size, &BLOOD_PAGE);
                let blood = Blood::moments(size.0, size.1, size.1 - 2, Instant::now());
                let mut motion = Motion::new(blood.calm(), live.clone(), BLOOD_PAGE);
                motion.area = Some(ScreenRect {
                    x: 0,
                    y: 0,
                    width: size.0,
                    height: size.1 - 2,
                });
                scope.spawn(move || flashes(motion, &live, &BLOOD_PAGE, cuts, rows));
            }
        }
    });
}

#[test]
fn in_calm_blood_a_wet_place_dries_slowly() {
    let mut field = Field::new(4, 4);
    let drop = Drop {
        x: 2.0,
        y: 4.0,
        path: (0.0, 0.0),
        fast: 0.0,
        radius: 2.0,
        strength: 9.0,
        rank: 0.0,
    };
    field.splat(drop);
    field.settle(0.1, Some(Drying::SLOW));
    assert_eq!(field.at(4, 4), Drying::FULL);
    for _ in 0..4 {
        field.settle(0.1, Some(Drying::SLOW));
    }
    assert_eq!(field.at(4, 4), Drying::FULL);
    let mut last = Drying::FULL;
    for _ in 0..3 {
        field.settle(0.1, Some(Drying::SLOW));
        field.settle(0.1, Some(Drying::SLOW));
        assert!(field.at(4, 4) < last && field.at(4, 4) > 0.0);
        last = field.at(4, 4);
    }
    field.settle(1.0, Some(Drying::SLOW));
    assert_eq!(field.at(4, 4), 0.0);
    assert_eq!(field.wet(), (0..0, 0..0));
}

#[test]
fn calm_round_drops_are_few_and_leave_the_slow_blood_alone() {
    let start = Instant::now();
    let mut all = Blood::spill(100, 40, (30, 12), start).calm();
    let mut round = Blood::spill(100, 40, (30, 12), start).calm_with_round_drops();
    let mut fields = [Field::new(100, 40), Field::new(100, 40)];
    let count = |blood: &Blood| {
        let (mut flying, mut slow) = (0, 0);
        blood.drops(|drop| {
            flying += usize::from(drop.fast == 1.0);
            slow += usize::from(drop.fast == 0.0);
        });
        (flying, slow)
    };
    let (mut most, mut frame) = (0, 0);
    while !all.is_over(start + FRAME * frame) {
        let now = start + FRAME * frame;
        all.advance(&[], now, &mut fields[0]);
        round.advance(&[], now, &mut fields[1]);
        if !round.is_over(now) {
            let (all, round) = (count(&all), count(&round));
            assert_eq!(all.1, round.1);
            assert!(round.0 * 4 <= all.0 + 40, "{} of {}", round.0, all.0);
            most = most.max(round.0);
        }
        frame += 1;
    }
    assert!(most > 5, "{most}");
    assert!(round.is_over(start + FRAME * frame));
}

#[test]
fn a_wound_in_the_first_line_shows_a_smaller_share_of_its_drops() {
    let start = Instant::now();
    let flying = |mut blood: Blood| {
        let (mut field, mut flying) = (Field::new(100, 40), 0);
        for frame in 0..180 {
            blood.advance(&[], start + FRAME * frame, &mut field);
            blood.drops(|drop| flying += usize::from(drop.fast == 1.0));
        }
        flying as f32
    };
    let share = |row| {
        let blood = || Blood::spill(100, 40, (8, row), start);
        flying(blood().calm_with_round_drops()) / flying(blood().calm())
    };
    let (first, middle) = (share(1), share(20));
    assert!(first > 0.01 && first < middle * 0.75, "{first} {middle}");
}

#[test]
fn the_full_splash_shows_only_the_drops_of_its_moment() {
    let start = Instant::now();
    let solid = vec![false; 100 * 40];
    let letters = (4..44).map(|column| (column, 6, "x".to_string()));
    let mut cut = Blood::moments(100, 40, 38, start);
    cut.add(Moment::Cut(letters.collect()), start);
    let mut deepest = 0.0_f32;
    for mut blood in [
        Blood::spill(100, 40, (30, 12), start),
        Blood::drain(100, 40, &solid, (30, 12), start),
        cut,
    ] {
        let mut field = Field::new(100, 40);
        let mut frame = 0;
        while !blood.is_over(start + FRAME * frame) {
            blood.advance(&solid, start + FRAME * frame, &mut field);
            let mut now = Field::new(100, 40);
            blood.drops(|drop| now.splat(drop));
            now.settle(0.0, None);
            for (x, y) in (0..80).flat_map(|y| (0..200).map(move |x| (x, y))) {
                assert_eq!(field.at(x, y), now.at(x, y));
                assert_eq!(field.relief(x, y), now.at(x, y));
                deepest = deepest.max(now.at(x, y));
            }
            frame += 1;
        }
    }
    // Nothing limits how deep it gets either.
    assert!(deepest > Drying::FULL, "{deepest}");
}

#[test]
fn one_setting_makes_all_blood_calm() {
    let load = |text: &str| {
        Config::load_user_toml(text, std::path::Path::new("config.toml"), &[])
            .unwrap()
            .config
            .calm_blood
    };
    assert!(!load("") && load("calm_blood = true"));

    for calm in [false, true] {
        let (mut editor, mut buffer) = bleeding_editor();
        editor.config.calm_blood = calm;
        let is_calm = |editor: &Editor| {
            let motion = editor.blood.motion.as_ref().unwrap();
            motion.blood.drying().is_some()
        };
        cut(&mut editor, (1, 0), (2, 0));
        assert_eq!(is_calm(&editor), calm, "a moment");
        for way in ["back", "there"] {
            editor.toggle_blood_mode().unwrap();
            assert_eq!(is_calm(&editor), calm, "the way {way}");
            editor.blood.motion = None;
            editor.render(&mut buffer).unwrap();
        }
    }
}
