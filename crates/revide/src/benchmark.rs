//! Repeatable editor-to-GPU timings without a desktop or a user profile.
//! This includes the actual editor, changed rows, egui and GPU completion.
//! It excludes OS input, event-loop scheduling, swapchain and scanout.
//! Set REVIDE_PROFILE_CSV to a file path for the detailed workloads.
//! Add REVIDE_PROFILE_LARGE=1 for 1800 × 1100 points at 2×, or
//! REVIDE_PROFILE_ULTRAWIDE=1 for a 6144 × 2560 desktop at 1×.
//! Set REVIDE_PROFILE_RECT=1 to time the explicit background fill.
//! Set REVIDE_PIXEL_RGBA=1 to run pixel checks on RGBA rather than BGRA.
mod profile;

use crate::{
    cursor::Cursor,
    effects::{CursorSettings, Effect},
    grid::{self, Grid},
    scene::Scene,
};
use eframe::{egui, egui_wgpu};
use red::{
    buffer::Buffer,
    config::Config,
    editor::{DetachedEditorCore, Editor},
    headless::{InputEvent, KeyCode, KeyKind},
    lsp::LspManager,
};
use std::time::{Duration, Instant};

fn press(code: KeyCode) -> InputEvent {
    InputEvent::Key {
        code,
        modifiers: vec![],
        key_kind: KeyKind::Press,
    }
}

#[test]
#[ignore = "requires a GPU adapter and an optimized build"]
fn editor_to_gpu() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(tokio::task::LocalSet::new().run_until(measure()))
                .unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn measure() -> anyhow::Result<()> {
    let profile_csv = std::env::var_os("REVIDE_PROFILE_CSV");
    let large =
        profile_csv.is_some() && std::env::var("REVIDE_PROFILE_LARGE").as_deref() == Ok("1");
    let ultrawide =
        profile_csv.is_some() && std::env::var("REVIDE_PROFILE_ULTRAWIDE").as_deref() == Ok("1");
    let start = Instant::now();
    let instance = wgpu::Instance::default();
    let adapter = instance.request_adapter(&Default::default()).await?;
    let (device, queue) = adapter.request_device(&Default::default()).await?;
    let format = if std::env::var("REVIDE_PIXEL_RGBA").as_deref() == Ok("1") {
        wgpu::TextureFormat::Rgba8Unorm
    } else {
        wgpu::TextureFormat::Bgra8Unorm
    };
    let target = (std::env::var("REVIDE_PROFILE_RECT").as_deref() != Ok("1")).then_some(format);
    // Pixel checks use eframe's default dithering. Preserve the existing
    // offscreen timing configuration for historical CSV comparisons.
    let mut renderer = egui_wgpu::Renderer::new(&device, format, None, 1, profile_csv.is_none());
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: if ultrawide {
            [6144, 2560]
        } else if large {
            [3600, 2200]
        } else {
            [2240, 1480]
        },
        pixels_per_point: if ultrawide { 1. } else { 2. },
    };
    let surface = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("benchmark"),
        size: wgpu::Extent3d {
            width: screen.size_in_pixels[0],
            height: screen.size_in_pixels[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = surface.create_view(&Default::default());
    let ctx = egui::Context::default();
    grid::fonts(&ctx, None, 400);
    let [w, h] = screen.size_in_pixels;
    let rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(w as f32, h as f32) / screen.pixels_per_point,
    );
    let begin = || {
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(screen.pixels_per_point);
        ctx.begin_pass(input);
        crate::scene::pacing::begin(&ctx);
        Grid::new(&ctx, rect.shrink(6.), 16.)
    };
    let grid = begin();
    let config = Config::from_user_toml_with_overrides(
        "disable_ai=true\n[lsp]\nenabled=false\n[clipboard]\nenabled=false",
        &[],
    )?;
    let root = tempfile::tempdir()?;
    let theme = red::theme::load(&config.theme, root.path())?;
    let source = if profile_csv.is_some() {
        profile::source()
    } else {
        "fn demo() { let greeting = \"Olá 東京\"; println!(\"{greeting}\"); }\n".repeat(10_000)
    };
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        grid.size.0.into(),
        grid.size.1.into(),
        config,
        theme,
        vec![Buffer::new(Some("bench.rs".into()), source)],
    )?;
    let mut core = DetachedEditorCore::embedded(editor).await?;
    let mut scene = Scene::default();
    let mut cursor = if profile_csv.is_some() {
        Cursor::default()
    } else {
        Cursor::new(CursorSettings {
            vfx_mode: vec![Effect::Railgun],
            animate_in_insert_mode: false,
            ..Default::default()
        })
    };
    let mut lines: Vec<_> = core.snapshot(None).lines.into_iter().map(Some).collect();
    let paint = |scene: &mut Scene, cursor: &mut Cursor, grid: &Grid, lines: &[_]| {
        let painter = ctx.layer_painter(egui::LayerId::background());
        let clear = scene.paint(&painter, grid, lines, target);
        cursor.paint(&painter, grid, scene.caret(), "", true);
        let output = ctx.end_pass();
        let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
        (output.textures_delta, shapes, clear)
    };
    let mut submit = |delta: egui::TexturesDelta,
                      shapes: &[egui::ClippedPrimitive],
                      clear: Option<[f32; 4]>|
     -> anyhow::Result<_> {
        let screen = egui_wgpu::ScreenDescriptor {
            pixels_per_point: ctx.pixels_per_point(),
            ..screen
        };
        for (id, image) in delta.set {
            renderer.update_texture(&device, &queue, id, &image);
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let buffers = renderer.update_buffers(&device, &queue, &mut encoder, shapes, &screen);
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear.map_or(
                            wgpu::Color::BLACK,
                            |[r, g, b, a]| wgpu::Color {
                                r: r.into(),
                                g: g.into(),
                                b: b.into(),
                                a: a.into(),
                            },
                        )),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, shapes, &screen);
        drop(pass);
        queue.submit(buffers.into_iter().chain([encoder.finish()]));
        let waiting = Instant::now();
        device.poll(wgpu::PollType::Wait)?;
        let wait = waiting.elapsed();
        for id in delta.free {
            renderer.free_texture(&id);
        }
        Ok(wait)
    };
    scene.update(&ctx, core.presentation(), &lines, false);
    let (delta, shapes, clear) = paint(&mut scene, &mut cursor, &grid, &lines);
    submit(delta, &shapes, clear)?;
    eprintln!(
        "GPU {:?}, grid {:?}, first offscreen frame {:.1} ms",
        adapter.get_info().name,
        grid.size,
        start.elapsed().as_secs_f64() * 1000.
    );
    if let Some(path) = profile_csv {
        let csv = profile::measure(&ctx, &mut core, grid.size.1, target, begin, submit).await?;
        core.shutdown().await;
        std::fs::write(path, csv)?;
        return Ok(());
    }
    for name in ["navigation", "typing"] {
        let mut samples = Vec::new();
        for n in 0..110 {
            let event = if name == "navigation" {
                KeyCode::Character('j')
            } else if n == 0 {
                KeyCode::Character('i')
            } else {
                KeyCode::Character('a')
            };
            let start = Instant::now();
            let delta = core.input(press(event)).await?;
            let presentation = core.presentation();
            let editor = start.elapsed();
            let grid = begin();
            scene.update(&ctx, presentation, &lines, true);
            for line in delta.lines {
                let row = line.row;
                lines[row] = Some(line);
            }
            let (textures, shapes, clear) = paint(&mut scene, &mut cursor, &grid, &lines);
            let painted = start.elapsed();
            submit(textures, &shapes, clear)?;
            let total = start.elapsed();
            if n >= 10 {
                samples.push([editor, painted - editor, total - painted, total]);
            }
        }
        for (i, part) in ["editor", "paint", "submit + GPU", "total"]
            .iter()
            .enumerate()
        {
            let mut times: Vec<Duration> = samples.iter().map(|sample| sample[i]).collect();
            times.sort_unstable();
            eprintln!(
                "{name} {part}: p50 {:.2} ms p95 {:.2} ms",
                times[49].as_secs_f64() * 1000.,
                times[94].as_secs_f64() * 1000.
            );
        }
        if name == "typing" {
            assert!(lines
                .iter()
                .flatten()
                .any(|line| line.text.contains("aaaaaaaaaa")));
        }
    }
    core.shutdown().await;

    for scale in [1., 1.25, 1.5, 2.] {
        let mut ink = grid::RetainedInk::default();
        let mut capture = |skip_base: bool,
                           dy: f32,
                           bg: egui::Color32,
                           clear: Option<[f32; 4]>|
         -> anyhow::Result<Vec<u8>> {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            ctx.begin_pass(input);
            let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512., 160.));
            let grid = Grid::new(&ctx, area, 16.);
            let mut p = ctx.layer_painter(egui::LayerId::background());
            let moving = dy != 0.;
            if moving {
                let viewport = egui::Rect::from_min_max(grid.pos(1, 0), grid.pos(12, 3));
                let covered = if skip_base {
                    viewport
                } else {
                    egui::Rect::NOTHING
                };
                if clear.is_none() {
                    // Keep contrasting pixels under the clip edges, as in a split.
                    p.rect_filled(area, 0., egui::Color32::WHITE);
                    crate::scene::paint_background(&p.with_clip_rect(area), bg, covered);
                }
                p = p.with_clip_rect(viewport);
                p.rect_filled(viewport, 0., bg);
            } else if clear.is_none() {
                p.rect_filled(area, 0., bg);
            }
            let rows = mixed_rows(bg);
            let n = rows.len();
            grid.paint_lines_behind(
                &p,
                rows.iter().map(|line| (line, dy)),
                egui::Rect::NOTHING,
                skip_base.then_some(bg),
                (skip_base && !moving).then_some(&mut ink),
            );
            let output = ctx.end_pass();
            let fills = output
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::Rect(_)))
                .count();
            let backgrounds = match (moving, skip_base) {
                _ if clear.is_some() => usize::from(moving),
                (false, _) => 1,
                (true, false) => 3, // Surround, full base, scrolling layer.
                (true, true) => 6,  // Surround, four strips, scrolling layer.
            };
            assert_eq!(fills, backgrounds + if skip_base { n } else { 3 * n });
            let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
            submit(output.textures_delta, &shapes, clear)?;
            read_pixels(
                &device,
                &queue,
                &surface,
                wgpu::Origin3d::ZERO,
                (area.width() * scale) as u32,
                (area.height() * scale) as u32,
            )
        };
        let dark = egui::Color32::from_rgb(24, 24, 24);
        let reference = capture(false, 0., dark, None)?;
        let fresh = capture(true, 0., dark, None)?;
        let skipped = capture(true, 0., dark, None)?;
        assert!(
            fresh == skipped,
            "retaining a line changed pixels at {scale}×"
        );
        let changed = reference
            .as_chunks::<4>()
            .0
            .iter()
            .zip(skipped.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("Background fill at {scale}×, differing pixels: {changed}");
        assert_eq!(changed, 0, "background changed adjacent ink at {scale}×");
        for dy in [-5.37, -0.5, 0.5, 4.25] {
            let reference = capture(false, dy, dark, None)?;
            let skipped = capture(true, dy, dark, None)?;
            assert!(
                reference == skipped,
                "scrolling changed pixels at {scale}×, offset {dy}"
            );
        }
        // Select different RGB channels to catch a swapped or linearized clear.
        for bg in [
            egui::Color32::from_rgb(11, 22, 35),
            egui::Color32::from_rgb(251, 245, 217),
        ] {
            let clear = crate::scene::clear_color(bg, format).expect("opaque UNORM background");
            for dy in [0., -5.37, 4.25] {
                let painted = capture(true, dy, bg, None)?;
                let cleared = capture(true, dy, bg, Some(clear))?;
                assert_eq!(cleared[..4], bg.to_array());
                assert!(painted == cleared, "GPU clear changed pixels at {scale}×, offset {dy}, background {bg:?}, {format:?}");
            }
        }
    }

    // A color boundary in a blank spacer must not change the preceding icon.
    // Exercise the real GPU painter at the reported font and Retina scale.
    grid::fonts(&ctx, Some("Maple Mono"), 400);
    let _ = begin();
    let grid = Grid::new(&ctx, rect.shrink(6.), 24.);
    let cell = (grid.cell * screen.pixels_per_point).round();
    let width = (cell.x as u32 * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT / 4);
    let height = cell.y as u32 * 5;
    let origin = wgpu::Origin3d {
        x: (grid.rect.left() * screen.pixels_per_point).round() as u32,
        y: (grid.rect.top() * screen.pixels_per_point).round() as u32,
        z: 0,
    };
    // Compare each icon at the same coordinates. Moving it down one row
    // can change rasterization by a color level on llvmpipe.
    let mut capture = |swap_spans: bool| -> anyhow::Result<_> {
        let (mut first, mut second) = status_rows();
        if swap_spans {
            std::mem::swap(&mut first.spans, &mut second.spans);
        }
        let painter = ctx.layer_painter(egui::LayerId::background());
        let mut rows = vec![Some(first), Some(second)];
        rows.extend(prompt_rows(2).into_iter().map(Some));
        let clear = Scene::default().paint(&painter, &grid, &rows, target);
        let output = ctx.end_pass();
        let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
        submit(output.textures_delta, &shapes, clear)?;
        read_pixels(&device, &queue, &surface, origin, width, height)
    };
    let rgba = capture(false)?;
    let _ = begin();
    let reference = capture(true)?;
    compare_rows(rgba, &reference, width, cell.x as u32, cell.y as u32)
}
fn mixed_rows(bg: egui::Color32) -> Vec<red::headless::LinePatch> {
    use red::{
        color::Color,
        headless::{LinePatch, StyledSpan},
        theme::Style,
    };
    let [r, g, b, _] = bg.to_array();
    let base = Color::Rgb { r, g, b };
    let highlight = Color::Rgb {
        r: 35,
        g: 85,
        b: 165,
    };
    let span = |text: &str, bg| StyledSpan {
        text: text.to_string(),
        style: Style {
            bg: Some(bg),
            italic: true,
            underline: true,
            ..Default::default()
        },
    };
    (0..4)
        .map(|row| {
            // Move the highlight between rows to expose vertical edge blending.
            let (end, left, middle) = if row % 2 == 0 {
                ("█┃  ", base, highlight)
            } else {
                ("abc ", highlight, base)
            };
            LinePatch {
                row,
                text: format!(" xé   東京 {end}"),
                spans: vec![span(" xé  ", left), span(" 東京 ", middle), span(end, base)],
            }
        })
        .collect()
}

fn status_rows() -> (red::headless::LinePatch, red::headless::LinePatch) {
    use red::{
        color::Color,
        headless::{LinePatch, StyledSpan},
        theme::Style,
    };
    let span = |text: &str, (r, g, b)| StyledSpan {
        text: text.into(),
        style: Style {
            fg: Some(Color::Rgb { r, g, b }),
            bg: Some(Color::Rgb {
                r: 235,
                g: 219,
                b: 219,
            }),
            ..Default::default()
        },
    };
    let row = |row, left, right| LinePatch {
        row,
        text: "  rust ".into(),
        spans: vec![span(left, (219, 150, 106)), span(right, (176, 98, 111))],
    };
    (row(0, " ", " rust "), row(1, "  ", "rust "))
}

/// A small prompt card with two separate top spans and a blank middle
/// row. Any incorrect pixel inside the card is a seam, not text.
pub(crate) fn prompt_rows(start: usize) -> Vec<red::headless::LinePatch> {
    use red::{
        color::Color,
        headless::{LinePatch, StyledSpan},
        theme::Style,
    };
    let fill = Color::Rgb {
        r: 222,
        g: 223,
        b: 227,
    };
    let edge = Color::Rgb {
        r: 48,
        g: 95,
        b: 152,
    };
    let bg = Color::Rgb {
        r: 250,
        g: 248,
        b: 247,
    };
    let span = |text: &str, fg, bg| StyledSpan {
        text: text.into(),
        style: Style {
            fg: Some(fg),
            bg: Some(bg),
            ..Default::default()
        },
    };
    [("╷", "▄▄", bg), ("│", "  ", fill), ("╵", "▀▀", bg)]
        .into_iter()
        .enumerate()
        .map(|(n, (rail, body, background))| {
            let spans = vec![
                span(rail, edge, bg),
                span(body, fill, background),
                span(body, fill, background),
                span(rail, edge, bg),
            ];
            LinePatch {
                row: start + n,
                text: format!("{rail}{body}{body}{rail}"),
                spans,
            }
        })
        .collect()
}

fn read_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    surface: &wgpu::Texture,
    origin: wgpu::Origin3d,
    width: u32,
    height: u32,
) -> anyhow::Result<Vec<u8>> {
    let bytes_per_row = width * 4;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("grid readback"),
        size: u64::from(height * bytes_per_row),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: surface,
            mip_level: 0,
            origin,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device.poll(wgpu::PollType::Wait)?;
    rx.recv()??;
    let mut rgba = readback.slice(..).get_mapped_range().to_vec();
    if surface.format() == wgpu::TextureFormat::Bgra8Unorm {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    Ok(rgba)
}

fn compare_rows(
    rgba: Vec<u8>,
    reference: &[u8],
    width: u32,
    cell_width: u32,
    row_height: u32,
) -> anyhow::Result<()> {
    use eframe::icon_data::IconDataExt;
    let height = row_height * 5;
    let status_bytes = (width * 4 * row_height * 2) as usize;
    let different = rgba[..status_bytes]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(reference[..status_bytes].as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count();
    eprintln!("Rust status icon, differing pixels: {different}");
    let top = 2 * row_height + row_height.div_ceil(2);
    let bottom = 4 * row_height + row_height.div_ceil(2);
    let mut seams = 0;
    for y in top..bottom {
        for x in cell_width..5 * cell_width {
            let i = ((y * width + x) * 4) as usize;
            if rgba[i..i + 4] != [222, 223, 227, 255] {
                seams += 1;
            }
        }
    }
    eprintln!("Prompt card, differing interior pixels: {seams}");
    if let Some(path) = std::env::var_os("REVIDE_GLYPH_PROBE") {
        let image = egui::IconData {
            width,
            height,
            rgba,
        };
        std::fs::write(path, image.to_png_bytes().map_err(anyhow::Error::msg)?)?;
    }
    assert_eq!(
        seams, 0,
        "a block or adjacent cell did not completely cover its bounds"
    );
    assert_eq!(
        different, 0,
        "status icon changed when the styled span ended before the space"
    );
    Ok(())
}

/// This order check runs even on builders with no GPU or installed icon fonts.
#[test]
fn all_cell_backgrounds_precede_ink_at_every_scale() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        ctx.begin_pass(input);
        let grid = Grid::new(
            &ctx,
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 480.)),
            24.,
        );
        let (first, second) = status_rows();
        let painter = ctx.layer_painter(egui::LayerId::background());
        grid.paint_lines(&painter, [(&first, -1.5), (&second, -1.5)].into_iter());
        let output = ctx.end_pass();
        let fills: Vec<_> = output
            .shapes
            .iter()
            .enumerate()
            .filter_map(|(n, shape)| match &shape.shape {
                egui::Shape::Rect(r) if r.fill == egui::Color32::from_rgb(235, 219, 219) => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(fills, [0, 1, 2, 3], "paint order at {scale}×");
        assert!(output.shapes.len() > 4);
        for col in 0..8 {
            assert_eq!(
                grid.coords(grid.pos(col, 1) + grid.cell * 0.5),
                (col as u16, 1)
            );
        }
    }
}
