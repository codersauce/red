//! Linked once to avoid resolving four conflicting versions of graphics dependencies
//! alongside Red. The editor runs on its own thread inside each framework's process.
use red::{
    buffer::Buffer,
    color::Color,
    config::Config,
    editor::{DetachedEditorCore, Editor},
    headless::{InputEvent, KeyCode, KeyKind},
    lsp::LspManager,
    unicode_utils::display_width,
};
use std::ffi::c_void;

extern "C" {
    fn observe_init();
    fn observe_paint(seq: u64);
    fn observe_now() -> f64;
}
#[no_mangle]
pub extern "C" fn revide_lab_init() {
    unsafe { observe_init() }
}
#[no_mangle]
pub extern "C" fn revide_lab_time() -> f64 {
    unsafe { observe_now() }
}
#[no_mangle]
pub extern "C" fn revide_lab_paint(seq: u64) {
    unsafe { observe_paint(seq) }
}

fn packed(c: Option<Color>, fallback: u32) -> u32 {
    match c {
        Some(Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. }) => {
            u32::from_be_bytes([0, r, g, b])
        }
        None => fallback,
    }
}
fn num(out: &mut Vec<u8>, n: usize) {
    out.extend(u16::try_from(n).unwrap().to_le_bytes());
}

#[no_mangle]
pub extern "C" fn revide_lab_run(
    state: *mut c_void,
    next: extern "C" fn(*mut c_void) -> u8,
    publish: extern "C" fn(*mut c_void, u64, usize, usize, *const u8, usize),
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(drive(state, next, publish)));
}
async fn drive(
    state: *mut c_void,
    next: extern "C" fn(*mut c_void) -> u8,
    publish: extern "C" fn(*mut c_void, u64, usize, usize, *const u8, usize),
) {
    use std::io::Write;
    let config=Config::from_user_toml_with_overrides(
            "disable_ai=true\nshow_whats_new=false\n[lsp]\nenabled=false\n[clipboard]\nenabled=false\n[updates]\nmode=\"off\"", &[]).unwrap();
    let theme = red::theme::load(&config.theme, &std::env::current_dir().unwrap()).unwrap();
    let fg = packed(theme.style.fg, 0xdddddd);
    let bg = packed(theme.style.bg, 0x181818);
    let source = (0..10_000)
        .map(|i| {
            format!("fn demo_{i:04}() {{ let word = \"Olá 東京\"; println!(\"{{word}}\"); }}\n")
        })
        .collect::<String>();
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        110,
        34,
        config,
        theme,
        vec![Buffer::new(Some("bench.rs".into()), source)],
    )
    .unwrap();
    let mut core = DetachedEditorCore::embedded(editor).await.unwrap();
    let mut retained = vec![String::new(); 34];
    let mut buf = Vec::with_capacity(32768);
    let mut n = 0u64;
    let mut delta = core.snapshot(None);
    let mut line = 0usize;
    let mut col = 0usize;
    let mut insert = false;
    let mut typed = String::new();
    let mut ch = '-';
    let mut start = revide_lab_time();
    loop {
        let meta = core.presentation();
        let done = revide_lab_time();
        let (x, y) = meta.caret.as_ref().unwrap().position;
        let changed = delta.lines.len();
        buf.clear();
        for row in delta.lines {
            retained[row.row] = row.text;
            num(&mut buf, row.row);
            num(&mut buf, row.spans.len());
            for s in row.spans {
                num(&mut buf, display_width(&s.text));
                buf.extend(packed(s.style.fg, fg).to_le_bytes());
                buf.extend(packed(s.style.bg, bg).to_le_bytes());
                buf.push(s.style.bold as u8 | (s.style.italic as u8) << 1);
                num(&mut buf, s.text.len());
                buf.extend(s.text.as_bytes());
            }
        }
        // Verify the active line directly, including the inserted prefix. The
        // fixture stays below one row during input until the text itself wraps.
        let valid = if !insert {
            retained[y].contains(&format!("demo_{line:04}(")) && x == 8 + col
        } else {
            let text = retained[..=y]
                .iter()
                .map(|s| {
                    s.chars()
                        .filter(|&c| matches!(c, 'a' | 'x'))
                        .collect::<String>()
                })
                .collect::<String>();
            text.ends_with(&typed)
        };
        publish(state, n, x, y, buf.as_ptr(), buf.len());
        std::io::stderr()
            .write_all(
                format!(
                    "C {n} {ch} {start:.9} {done:.9} {} {changed} {x} {y} {} {}\n",
                    delta.revision,
                    valid as u8,
                    typed.len()
                )
                .as_bytes(),
            )
            .unwrap();
        let key = next(state);
        if key == 0 {
            break;
        }
        ch = key as char;
        if insert {
            typed.push(ch)
        } else {
            match ch {
                'h' => col = col.saturating_sub(1),
                'l' => col += 1,
                'j' => line += 1,
                'k' => line = line.saturating_sub(1),
                'i' => insert = true,
                _ => {}
            }
        }
        n += 1;
        start = revide_lab_time();
        delta = core
            .input(InputEvent::Key {
                code: KeyCode::Character(ch),
                modifiers: vec![],
                key_kind: KeyKind::Press,
            })
            .await
            .unwrap();
    }
    core.shutdown().await;
}
