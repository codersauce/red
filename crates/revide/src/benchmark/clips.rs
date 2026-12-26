//! Film the cursor effects with the real editor and painter, off screen.
//! The clock advances one video frame at a time, so a clip never stutters.
//!
//! REVIDE_CLIPS="$PWD/target/clips" cargo test --release -p revide film_effects -- --ignored
//!
//! Needs ffmpeg. REVIDE_CLIP=blood films a single effect.
use super::{press, read_pixels};
use crate::{
    cursor::Cursor,
    effects::{CursorSettings, Effect, Page},
    grid::{self, Grid},
    scene::Scene,
};
use eframe::{egui, egui_wgpu};
use red::{
    buffer::Buffer,
    config::Config,
    editor::{DetachedEditorCore, Editor},
    headless::KeyCode,
    lsp::LspManager,
};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const FPS: usize = 60;
const SIZE: [u32; 2] = [1600, 1000];
const SCALE: f32 = 2.;

const BLOOD: &str = r#"struct Beat { lub: u64, dub: u64 }

fn beat(bpm: u64) -> Beat {
    let lub = 60_000 / bpm
    Beat { lub, dub: lub / 3 }
}

test "blood is red" {
    let heart = beat(96)
    assert heart.lub == 625
    assert heart.dub < heart.lub
}
"#;

const RUST: &str = r#"struct Shot {
    iso: u16,
    seconds: u16,
}

impl Shot {
    fn is_night(&self) -> bool {
        self.iso >= 1600 && self.seconds > 8
    }
}

fn main() {
    let night = Shot { iso: 1600, seconds: 15 };
    println!("{} s", night.seconds);
    assert!(night.is_night());
}
"#;

/// Seconds to wait, then the keys to press together.
type Script = &'static [(f64, &'static str)];

const TOUR: Script = &[
    (0.7, "G"),
    (1.2, "gg"),
    (1.2, "7j$"),
    (1.1, "gg0"),
    (1.1, "13j$"),
    (1.1, "7k0"),
    (1.1, "gg"),
    (1.4, ""),
];
const BEATS: Script = &[
    (0.7, "G"),
    (1.5, "gg"),
    (1.3, "4j$"),
    (1.3, "4j0"),
    (1.2, "3j$"),
    (4.2, ""),
];
const LOOPS: Script = &[
    (0.6, "7j$"),
    (0.16, "G0"),
    (0.16, "gg$"),
    (0.16, "13j$"),
    (0.16, "7k0"),
    (0.16, "gg$"),
    (0.16, "7j$"),
    (0.16, "G0"),
    (1.1, "gg"),
    (0.9, "13j$"),
    (0.9, "7k"),
    (0.9, "gg0"),
    (1.3, ""),
];
/// `:blood`, then text that is deleted and saved. `\r` is the Enter key.
const BLEEDS: Script = &[
    (0.8, "6j"),
    (0.5, ":blood\r"),
    (5.6, "jdd"),
    (1.9, "3dd"),
    (2.2, "kkdd"),
    (1.8, "u"),
    (0.8, ":blood\r"),
    (2.6, ""),
];
const EDITS: Script = &[
    (0.7, "7jj"),
    (0.6, "k"),
    (0.5, "dd"),
    (1.2, "u"),
    (1.0, "2k5dd"),
    (1.3, "u"),
    (1.0, "gg13jwd$"),
    (1.2, "u"),
    (1.3, ""),
];

#[test]
#[ignore = "requires a GPU adapter, ffmpeg and an optimized build"]
fn film_effects() {
    let out = std::env::var_os("REVIDE_CLIPS").expect("set REVIDE_CLIPS to a directory");
    let only = std::env::var("REVIDE_CLIP").ok();
    std::fs::create_dir_all(&out).unwrap();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            for (name, effect, script) in [
                ("liquid", Effect::None, BLEEDS),
                ("liquid-light", Effect::None, BLEEDS),
                ("blood", Effect::Blood, BEATS),
                ("portal", Effect::Portal, TOUR),
                ("tesla", Effect::Tesla, TOUR),
                ("silk", Effect::Silk, LOOPS),
                ("wake", Effect::Wake, TOUR),
                ("shatter", Effect::Shatter, EDITS),
            ] {
                if only.as_ref().is_none_or(|only| only == name) {
                    let path = Path::new(&out).join(format!("{name}.mp4"));
                    let film = film(effect, script, &path);
                    runtime
                        .block_on(tokio::task::LocalSet::new().run_until(film))
                        .unwrap();
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn film(effect: Effect, script: Script, path: &Path) -> anyhow::Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = instance.request_adapter(&Default::default()).await?;
    let (device, queue) = adapter.request_device(&Default::default()).await?;
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let mut renderer = egui_wgpu::Renderer::new(&device, format, None, 1, true);
    let [width, height] = SIZE;
    let surface = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("clip"),
        size: wgpu::Extent3d {
            width,
            height,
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
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: SIZE,
        pixels_per_point: SCALE,
    };
    let mut encoder = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "rawvideo"])
        .args(["-pix_fmt", "rgba", "-s", &format!("{width}x{height}")])
        .args(["-r", &FPS.to_string(), "-i", "-"])
        .args(["-c:v", "libx264", "-crf", "14", "-pix_fmt", "yuv420p"])
        .args(["-movflags", "+faststart"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut video = encoder.stdin.take().expect("piped");

    let ctx = egui::Context::default();
    grid::fonts(&ctx, None, 400);
    let area = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(width as f32, height as f32) / SCALE,
    );
    let begin = |time: f64| {
        let mut input = egui::RawInput {
            screen_rect: Some(area),
            time: Some(time),
            focused: true,
            ..Default::default()
        };
        let root = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        root.native_pixels_per_point = Some(SCALE);
        ctx.begin_pass(input);
        crate::scene::pacing::begin(&ctx);
        Grid::new(&ctx, area.shrink(6.), 17.)
    };
    let size = begin(0.).size;
    // The first pass uploads the font atlas that later passes only extend.
    for (id, image) in ctx.end_pass().textures_delta.set {
        renderer.update_texture(&device, &queue, id, &image);
    }

    let config = Config::from_user_toml_with_overrides(
        "disable_ai=true\n[lsp]\nenabled=false\n[clipboard]\nenabled=false",
        &[],
    )?;
    let root = tempfile::tempdir()?;
    let light = path.to_string_lossy().ends_with("-light.mp4");
    let name = if light {
        "red-light.json"
    } else {
        &config.theme
    };
    let theme = red::theme::load(name, root.path())?;
    let (file, source) = if matches!(effect, Effect::Blood | Effect::None) {
        ("heart.blood", BLOOD)
    } else {
        ("light.rs", RUST)
    };
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        size.0.into(),
        size.1.into(),
        config,
        theme,
        vec![Buffer::new(Some(file.into()), source.into())],
    )?;
    let mut core = DetachedEditorCore::embedded(editor).await?;
    let mut lines: Vec<_> = core.snapshot(None).lines.into_iter().map(Some).collect();
    let mut scene = Scene::default();
    scene.update(&ctx, core.presentation(), &lines, false);
    let mut cursor = Cursor::new(CursorSettings {
        vfx_mode: vec![effect],
        ..Default::default()
    });

    // The first screen precedes the window bar. Settle before filming.
    for key in [KeyCode::Character('l'), KeyCode::Character('h')] {
        let delta = core.input(press(key)).await?;
        for line in delta.lines {
            let row = line.row;
            lines[row] = Some(line);
        }
    }
    scene.update(&ctx, core.presentation(), &lines, false);

    let mut bleed = crate::blood::Bleed::default();
    let mut frame = 0;
    for (wait, keys) in script {
        let end = frame + (wait * FPS as f64) as usize;
        while frame < end {
            let now = 1. + frame as f64 / FPS as f64;
            let grid = begin(now);
            if frame + 1 == end {
                for key in keys.chars() {
                    let before = (scene.viewport().cloned(), lines.clone());
                    let key = match key {
                        '\r' => KeyCode::Enter,
                        key => KeyCode::Character(key),
                    };
                    let delta = core.input(press(key)).await?;
                    let bleeding = core.take_bleeding();
                    let bleeds = crate::blood::Bleed::takes_cut(&bleeding);
                    bleed.start(bleeding, &grid, &lines, scene.fill(), now);
                    scene.update(&ctx, core.presentation(), &lines, true);
                    for line in delta.lines {
                        let row = line.row;
                        lines[row] = Some(line);
                    }
                    let (Some(old), Some(page)) = (&before.0, scene.page(&grid, &lines)) else {
                        continue;
                    };
                    if !bleeds && page.view.is_some_and(|new| new.revision != old.revision) {
                        let before = Page::new(&grid, &before.1, page.background, old);
                        let mode = scene.caret().expect("a focused editor").mode;
                        cursor.edited(&before, &page, mode, now);
                    }
                }
            }
            let painter = ctx.layer_painter(egui::LayerId::background());
            scene.images_later = bleed.is_moving();
            let clear = scene.paint(&painter, &grid, &lines, Some(format));
            bleed.paint(&painter, &grid, &lines, scene.fill(), Some(format), now);
            if scene.images_later {
                scene.paint_images(&painter, &grid);
            }
            let page = scene.page(&grid, &lines);
            cursor.paint(&painter, &grid, scene.caret(), "", page, true);
            let output = ctx.end_pass();
            let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
            for (id, image) in output.textures_delta.set {
                renderer.update_texture(&device, &queue, id, &image);
            }
            let mut commands = device.create_command_encoder(&Default::default());
            let buffers = renderer.update_buffers(&device, &queue, &mut commands, &shapes, &screen);
            let [r, g, b, a] = clear.unwrap_or([0., 0., 0., 1.]).map(f64::from);
            let mut pass = commands
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            renderer.render(&mut pass, &shapes, &screen);
            drop(pass);
            queue.submit(buffers.into_iter().chain([commands.finish()]));
            for id in output.textures_delta.free {
                renderer.free_texture(&id);
            }
            let origin = wgpu::Origin3d::ZERO;
            video.write_all(&read_pixels(
                &device, &queue, &surface, origin, width, height,
            )?)?;
            frame += 1;
        }
    }
    drop(video);
    core.shutdown().await;
    anyhow::ensure!(encoder.wait()?.success(), "ffmpeg failed");
    Ok(())
}

#[test]
#[ignore = "reports timings, and needs an optimized build"]
fn effects_on_a_large_screen() {
    use crate::effects::{Effects, Jump};
    use red::headless::{LinePatch, StyledSpan};

    let ctx = egui::Context::default();
    let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2400., 1600.));
    let text = "let heart = beat(96) // lub dub ".repeat(8);
    let lines: Vec<_> = (0..80)
        .map(|row| {
            let spans = vec![StyledSpan {
                text: text.clone(),
                style: Default::default(),
            }];
            let text = text.clone();
            Some(LinePatch { row, text, spans })
        })
        .collect();
    for effect in [
        Effect::None,
        Effect::Railgun,
        Effect::Blood,
        Effect::Portal,
        Effect::Tesla,
        Effect::Silk,
        Effect::Wake,
        Effect::Shatter,
    ] {
        let settings = CursorSettings {
            vfx_mode: vec![effect],
            ..Default::default()
        };
        let mut fx = Effects::default();
        let mut times = Vec::new();
        for frame in 0..60 {
            let now = f64::from(frame) / 120.;
            ctx.begin_pass(egui::RawInput {
                screen_rect: Some(area),
                time: Some(now),
                ..Default::default()
            });
            let grid = Grid::new(&ctx, area, 16.);
            let page = Page {
                grid: &grid,
                lines: &lines,
                background: egui::Color32::BLACK,
                rows: 0..80,
                cols: 0..240,
                view: None,
            };
            if frame == 0 {
                // Corner to corner, and a whole line of letters.
                fx.jump(
                    &settings,
                    Jump {
                        from: grid.pos(1, 1),
                        to: grid.pos(230, 75),
                        cell: grid.cell,
                        color: egui::Color32::RED,
                        now,
                        duration: 0.15,
                    },
                );
                if effect == Effect::Shatter {
                    fx.rehearse(&page, 10, false, now);
                }
            }
            let start = std::time::Instant::now();
            let painter = ctx.layer_painter(egui::LayerId::background());
            fx.paint_text(&painter, &settings, &page, now);
            fx.paint(&painter, &settings, grid.cell, egui::Color32::RED, now);
            let output = ctx.end_pass();
            let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        times.sort_by(f64::total_cmp);
        eprintln!(
            "{effect:?}: median {:.2} ms, worst {:.2} ms",
            times[30], times[59]
        );
    }
}
