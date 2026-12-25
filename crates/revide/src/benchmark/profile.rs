//! One submitted frame per input, plus forced repaints without editor work.
use super::{egui, press, Cursor, DetachedEditorCore, Duration, Grid, Instant, KeyCode, Scene};
use red::editor::Action;
use std::fmt::Write;

pub(super) fn source() -> String {
    let mut source = String::new();
    for i in 0..10_000 {
        writeln!(
            source,
            "fn demo_{i:04}() {{ let word = \"Olá 東京\"; println!(\"{{word}}\"); }}"
        )
        .unwrap();
    }
    source
}

#[derive(Clone, Copy)]
enum Workload {
    Redraw,
    Horizontal,
    Scroll(bool),
    History,
    Typing,
}

pub(super) async fn measure(
    ctx: &egui::Context,
    core: &mut DetachedEditorCore,
    height: u16,
    target: Option<wgpu::TextureFormat>,
    begin: impl Fn() -> Grid,
    mut submit: impl FnMut(
        egui::TexturesDelta,
        &[egui::ClippedPrimitive],
        Option<[f32; 4]>,
    ) -> anyhow::Result<Duration>,
) -> anyhow::Result<String> {
    use Workload::*;
    const WARMUP: usize = 10;
    const SAMPLES: usize = 100;
    let mut csv = String::from("scenario,index,input_ns,presentation_ns,update_ns,paint_ns,tessellate_ns,submit_ns,wait_ns,total_ns,changed_rows,shapes\n");
    for workload in [
        Redraw,
        Horizontal,
        Scroll(true),
        Scroll(false),
        History,
        Typing,
    ] {
        // Reset outside the sample. Both scroll runs traverse the same lines,
        // starting far enough down that every measured j moves the viewport.
        for c in "gg0".chars() {
            core.input(press(KeyCode::Character(c))).await?;
        }
        match workload {
            Scroll(_) => {
                for _ in 0..height {
                    core.input(press(KeyCode::Character('j'))).await?;
                }
            }
            History => {
                for key in [
                    KeyCode::Character('i'),
                    KeyCode::Character('q'),
                    KeyCode::Escape,
                ] {
                    core.input(press(key)).await?;
                }
            }
            Typing => {
                core.input(press(KeyCode::Character('i'))).await?;
            }
            _ => {}
        }
        let mut lines: Vec<_> = core.snapshot(None).lines.into_iter().map(Some).collect();
        let mut scene = Scene::default();
        scene.update(ctx, core.presentation(), &lines, false);
        let mut cursor = Cursor::default();
        let motion = !matches!(workload, Scroll(false));
        let (initial_x, initial_y) = scene.caret().unwrap().position;
        // Native Cmd+Z and Cmd+Shift+Z are distinct commands. Alternate them
        // to avoid growing history and keep 100 samples of each direction.
        let stride = if matches!(workload, History) { 2 } else { 1 };
        for n in 0..(WARMUP + SAMPLES) * stride {
            let even = n % 2 == 0;
            let start = Instant::now();
            let (name, delta) = match workload {
                Redraw => ("redraw", None),
                Horizontal => {
                    let key = if even { 'l' } else { 'h' };
                    (
                        "horizontal",
                        Some(core.input(press(KeyCode::Character(key))).await?),
                    )
                }
                Scroll(_) => {
                    let name = if motion { "scroll_on" } else { "scroll_off" };
                    (
                        name,
                        Some(core.input(press(KeyCode::Character('j'))).await?),
                    )
                }
                History if even => ("undo", Some(core.window_action(Action::Undo).await?)),
                History => ("redo", Some(core.window_action(Action::Redo).await?)),
                Typing => (
                    "typing",
                    Some(core.input(press(KeyCode::Character('a'))).await?),
                ),
            };
            let input = if delta.is_some() {
                start.elapsed()
            } else {
                Duration::ZERO
            };
            let next = delta.map(|d| (core.presentation(), d.lines));
            let presented = if next.is_some() {
                start.elapsed()
            } else {
                Duration::ZERO
            };
            let grid = begin();
            let mut changed_rows = 0;
            if let Some((presentation, patches)) = next {
                scene.update(ctx, presentation, &lines, motion);
                changed_rows = patches.len();
                for line in patches {
                    let row = line.row;
                    lines[row] = Some(line);
                }
            }
            let painter = ctx.layer_painter(egui::LayerId::background());
            let updated = start.elapsed();
            let clear = scene.paint(&painter, &grid, &lines, target);
            cursor.paint(
                &painter,
                &grid,
                scene.caret(),
                "",
                scene.page(&grid, &lines),
                motion,
            );
            let painted = start.elapsed();
            let output = ctx.end_pass();
            let shapes = output.shapes.len();
            let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
            let ready = start.elapsed();
            let wait = submit(output.textures_delta, &meshes, clear)?;
            let total = start.elapsed();

            let (x, y) = scene.caret().unwrap().position;
            let row = &lines[y].as_ref().unwrap().text;
            match workload {
                Horizontal => assert_eq!(x, initial_x + usize::from(even)),
                Scroll(_) => {
                    assert_eq!(y, initial_y, "cursor moved instead of scrolling");
                    let line = usize::from(height) + n + 1;
                    assert!(
                        row.contains(&format!("demo_{line:04}(")),
                        "{name} at {line}: {row}"
                    );
                }
                History => {
                    assert!(row.contains("fn demo_0000"));
                    assert_eq!(row.contains("qfn demo_0000"), !even);
                }
                _ => {}
            }
            if let Some(index) = (n / stride).checked_sub(WARMUP) {
                let times = [
                    input,
                    presented - input,
                    updated - presented,
                    painted - updated,
                    ready - painted,
                    total - ready - wait,
                    wait,
                    total,
                ];
                write!(csv, "{name},{index}").unwrap();
                for time in times {
                    write!(csv, ",{}", time.as_nanos()).unwrap();
                }
                writeln!(csv, ",{changed_rows},{shapes}").unwrap();
            }
        }
        match workload {
            History => {
                core.window_action(Action::Undo).await?;
            }
            Typing => {
                // No ASCII 'a' occurs in the fixture. Count the entire edit
                // across any wrapped rows, excluding the status line.
                let last_y = scene.caret().unwrap().position.1;
                let inserted: usize = lines[initial_y..=last_y]
                    .iter()
                    .flatten()
                    .map(|line| line.text.matches('a').count())
                    .sum();
                assert_eq!(inserted, WARMUP + SAMPLES);
            }
            _ => {}
        }
    }
    Ok(csv)
}
