use super::*;
use crate::{
    buffer::Buffer,
    config::{Config, MarkdownImagesMode},
    lsp::LspManager,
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
    motion.compose(&live, &BLOOD_PAGE, &[]);
    let cell = &motion.frame.cells[17 * live.width + 4];
    assert_eq!(cell.text, "x");
    // Blood is still far away, so new text belongs to the old page.
    assert_eq!((cell.style.fg, cell.style.bg), (PAGE.fg, PAGE.bg));
}

#[test]
fn text_typed_between_two_steps_shows_through_blood() {
    let start = Instant::now();
    let mut motion = Motion::new(page(&PAGE), PAGE, (30, 6), false, start);
    let mut live = page(&BLOOD_PAGE);
    let mut now = start;
    let index = loop {
        now += Duration::from_millis(33);
        assert!(!motion.is_over(now));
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
    let mut motion = Motion::new(page(&PAGE), PAGE, (30, 6), false, start);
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
    motion.started -= passed;
    motion.last_step -= passed;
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
