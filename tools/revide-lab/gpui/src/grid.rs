//! Minimal native GPUI grid. Red owns all editor state and the ordered key stream.
#[path = "../../shared/lab.rs"]
pub(crate) mod lab;

use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Pixels, Point, TextRun, Window, canvas, div,
    fill, font, point, prelude::*, px, rgb, size,
};
use lab::{Frame, Lab};

pub(crate) struct Grid {
    editor: Lab,
    focus: FocusHandle,
}

impl Grid {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        super::focus(window, &focus, cx);
        // Only the notification can coalesce. Every key reaches the editor in order.
        let (wake, changes) = async_channel::bounded(1);
        let editor = Lab::new(move || {
            let _ = wake.try_send(());
        });
        cx.spawn(async move |grid, cx| {
            while changes.recv().await.is_ok() {
                if grid.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { editor, focus }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if !key.modifiers.modified()
            && matches!(key.key.as_str(), "h" | "l" | "j" | "k" | "i" | "a" | "x")
        {
            self.editor.send(key.key.as_bytes()[0] as char);
            cx.stop_propagation();
        }
    }
}

const CELL_W: f32 = 10.;
const CELL_H: f32 = 21.;

fn origin(col: usize, row: usize) -> Point<Pixels> {
    point(px(10. + col as f32 * CELL_W), px(13. + row as f32 * CELL_H))
}

fn paint(frame: &Frame, window: &mut Window, cx: &mut App) {
    let origin = |x, y| origin(x, y) + point(px(0.), px(frame.offset()));
    for (y, row) in frame.rows.iter().enumerate() {
        for run in row {
            window.paint_quad(fill(
                Bounds::new(
                    origin(run.col, y),
                    size(px(run.width as f32 * CELL_W), px(CELL_H)),
                ),
                rgb(run.bg),
            ));
        }
    }
    for (y, row) in frame.rows.iter().enumerate() {
        for run in row {
            if run.text.trim().is_empty() {
                continue;
            }
            let mut face = font("Menlo");
            if run.bold {
                face = face.bold();
            }
            if run.italic {
                face = face.italic();
            }
            let style = TextRun {
                len: run.text.len(),
                font: face,
                color: rgb(run.fg).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                window
                    .text_system()
                    .shape_line(run.text.clone().into(), px(16.), &[style], None);
            super::paint_line(&line, origin(run.col, y), px(CELL_H), window, cx);
        }
    }
    let (x, y) = frame.cursor;
    window.paint_quad(fill(
        Bounds::new(origin(x, y), size(px(2.), px(CELL_H))),
        rgb(0xff8800),
    ));
    lab::painted(frame.seq);
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.clone();
        div()
            .size_full()
            .bg(rgb(0x181818))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        if let Some(frame) = editor.snapshot() {
                            paint(&frame, window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }
}
