//! Minimal Rune frontend for the shared Revide latency comparison.
#[path = "../../shared/lab.rs"]
mod lab;

use rune::{App, AppSpec, Color, Cx, El, Family, Key, KeyEvent, Mods, TextStyle, Tx, el, text};
use std::cell::Cell;

const CELL: f32 = 10.0;
const HEIGHT: f32 = 21.0;

#[derive(Default)]
struct Window {
    editor: Option<lab::Lab>,
    displayed: Cell<Option<u64>>,
}

fn key(window: &mut Window, event: &KeyEvent, tx: &mut Tx) -> bool {
    let (Some(editor), Key::Text(value)) = (&window.editor, &event.key) else {
        return false;
    };
    if event.mods != Mods::NONE
        || !matches!(value.as_str(), "h" | "l" | "j" | "k" | "i" | "a" | "x")
    {
        return false;
    }
    editor.send(value.as_bytes()[0] as char);
    // The bridge wakes Rune when the result is ready. No UI mutation on input.
    tx.live_only();
    true
}

fn view(window: &Window, _: &mut Cx<Window>) -> El {
    let mut root = el()
        .w_full()
        .h_full()
        .fill(Color::srgb(0x181818))
        .instant_changes();
    let Some(frame) = window.editor.as_ref().and_then(lab::Lab::snapshot) else {
        return root;
    };
    // Paint all backgrounds first to keep italic overhangs visible.
    for (row, runs) in frame.rows.iter().enumerate() {
        let y = 13.0 + row as f32 * HEIGHT + frame.offset();
        for run in runs {
            root.push_child(
                el().size(run.width as f32 * CELL, HEIGHT)
                    .absolute(10.0 + run.col as f32 * CELL, y)
                    .fill(Color::srgb(run.bg)),
            );
        }
    }
    for (row, runs) in frame.rows.iter().enumerate() {
        let y = 13.0 + row as f32 * HEIGHT + frame.offset();
        for run in runs {
            if run.text.trim().is_empty() {
                continue;
            }
            let mut style = TextStyle::new(16.0, if run.bold { 700.0 } else { 400.0 })
                .family(Family::Named("Menlo"))
                .lh(HEIGHT);
            style.italic = run.italic;
            root.push_child(
                text(run.text.as_str())
                    .font(style)
                    .color(Color::srgb(run.fg))
                    .absolute(10.0 + run.col as f32 * CELL, y),
            );
        }
    }
    let (x, y) = frame.cursor;
    root.push_child(
        el().size(2.0, HEIGHT)
            .absolute(
                10.0 + x as f32 * CELL,
                13.0 + y as f32 * HEIGHT + frame.offset(),
            )
            .fill(Color::srgb(0xff8800)),
    );
    window.displayed.set(Some(frame.seq));
    lab::painted(frame.seq);
    root
}

fn main() {
    lab::init();
    let spec = AppSpec::<Window> {
        setup: Some(|window, wake| {
            window.editor = Some(lab::Lab::new(move || wake()));
        }),
        poll: Some(|window, _, tx| {
            let latest = window.editor.as_ref().and_then(lab::Lab::snapshot);
            if latest.as_ref().map(|frame| frame.seq) == window.displayed.get() {
                return false;
            }
            tx.instant();
            true
        }),
        ..AppSpec::new("Revide · Rune", (1120.0, 740.0), Window::default, view)
    };
    App::new(spec).on_key_capture(key).run();
}
