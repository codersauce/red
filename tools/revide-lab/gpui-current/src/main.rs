//! GPUI platform and text API differences. The grid is shared between builds.
#[path = "../../gpui/src/grid.rs"]
mod grid;
use gpui::{
    App, FocusHandle, Pixels, Point, ShapedLine, TitlebarOptions, Window, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use grid::{Grid, lab};

fn focus(window: &mut Window, focus: &FocusHandle, cx: &mut App) {
    window.focus(focus, cx);
}

fn paint_line(
    line: &ShapedLine,
    origin: Point<Pixels>,
    height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    line.paint(origin, height, gpui::TextAlign::Left, None, window, cx)
        .expect("paint text");
}

fn main() {
    lab::init();
    gpui_platform::application().run(|cx: &mut App| {
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Revide · GPUI standalone".into()),
                    ..Default::default()
                }),
                // This revision uses outer bounds. Allow 32 points for the macOS title bar.
                window_bounds: Some(WindowBounds::centered(None, size(px(1120.), px(772.)), cx)),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Grid::new(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
