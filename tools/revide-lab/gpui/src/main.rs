//! GPUI platform and text API differences. The grid is shared between builds.
mod grid;
use gpui::{
    App, FocusHandle, Pixels, Point, ShapedLine, TitlebarOptions, Window, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use grid::{Grid, lab};

fn focus(window: &mut Window, focus: &FocusHandle, _cx: &mut App) {
    window.focus(focus);
}

fn paint_line(
    line: &ShapedLine,
    origin: Point<Pixels>,
    height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    line.paint(origin, height, window, cx).expect("paint text");
}

fn main() {
    lab::init();
    gpui::Application::new().run(|cx: &mut App| {
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Revide · GPUI".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::centered(size(px(1120.), px(740.)), cx)),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Grid::new(window, cx)),
        )
        .expect("open GPUI window");
        cx.activate(true);
    });
}
