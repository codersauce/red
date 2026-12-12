#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod accessibility;
#[cfg(test)]
mod benchmark;
mod bridge;
mod cursor;
#[cfg(target_os = "macos")]
mod documents;
mod effects;
mod grid;
mod input;
#[cfg(target_os = "macos")]
mod menu;
mod scene;
mod settings;
use bridge::{Bridge, Request};
use clap::Parser;
use eframe::egui::*;
use grid::Grid;
use red::{
    cli::Args,
    editor::Action,
    headless::{InputEvent, LinePatch},
};
use std::collections::VecDeque;

#[derive(Parser)]
#[command(version, about = "Revide — Red in a native window")]
struct Options {
    #[command(flatten)]
    desktop: settings::Overrides,
    /// Print the effective Revide settings and exit without a window.
    #[arg(long)]
    print_config: bool,
    #[arg(long, conflicts_with_all = ["root", "files"])]
    resume: bool,
    #[arg(short, long)]
    root: Option<String>,
    files: Vec<String>,
}
fn window_icon() -> IconData {
    // eframe also replaces the running Dock icon. Keep its margins identical
    // to the ICNS that Finder uses before the app has launched.
    #[cfg(target_os = "macos")]
    let png = include_bytes!("../../../images/revide/revide-macos.png");
    #[cfg(not(target_os = "macos"))]
    let png = include_bytes!("../../../images/revide/revide-256.png");
    eframe::icon_data::from_png_bytes(png).expect("bundled icon")
}

fn main() -> eframe::Result {
    // Red invokes the current executable for these helpers, including on GUI launches.
    let mut args = std::env::args_os().skip(1);
    match (
        args.next().as_deref().and_then(|s| s.to_str()),
        args.next().as_deref().and_then(|s| s.to_str()),
    ) {
        (Some("husk"), Some("lsp")) => {
            let status = husk_cli::run_from_with_host(
                std::env::args_os().skip(1),
                Some(red::plugin::language_host()),
            );
            std::process::exit(if status == std::process::ExitCode::SUCCESS {
                0
            } else {
                1
            });
        }
        (Some("plugin"), Some("__worker")) => {
            let Some(path) = args.next() else {
                std::process::exit(2)
            };
            let rt = tokio::runtime::Runtime::new().expect("plugin worker runtime");
            if let Err(e) = rt.block_on(red::run_plugin_worker(std::path::Path::new(&path))) {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
            return Ok(());
        }
        _ => {}
    }
    let opts = Options::parse();

    let mut args = Args::parse_from(["revide"]);
    args.files = opts.files;
    args.config_overrides = opts.desktop.config.clone();
    let source = settings::Source::new(opts.desktop);
    let loaded = source.load().map(Box::new);
    let settings = loaded
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e:#}"))
        .and_then(|config| source.settings(config));
    if opts.print_config {
        match settings.and_then(|s| Ok(toml::to_string_pretty(&s)?)) {
            Ok(contents) => print!("{contents}"),
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(2);
            }
        }
        return Ok(());
    }
    args.root = opts.root;
    #[cfg(target_os = "macos")]
    let documents = documents::Documents::register();
    args.resume = opts.resume;
    let title = args
        .files
        .first()
        .map_or_else(|| "Revide".to_owned(), |p| format!("{p} — Revide"));
    let options = eframe::NativeOptions {
        centered: cfg!(windows) && !eframe::storage_dir("Revide").is_some_and(|p| p.exists()),
        viewport: ViewportBuilder::default()
            .with_inner_size([1100., 740.])
            .with_min_inner_size([320., 200.])
            .with_icon(window_icon())
            .with_title(title),
        ..Default::default()
    };
    eframe::run_native(
        "Revide",
        options,
        Box::new(move |cc| {
            let (settings, error) = match settings {
                Ok(s) => (s, None),
                Err(e) => (settings::Settings::default(), Some(format!("{e:#}"))),
            };
            #[cfg(target_os = "macos")]
            {
                args.files.extend(documents.take(&cc.egui_ctx));
                if args.root.is_none()
                    && !args.resume
                    && std::env::current_dir().is_ok_and(|p| p == std::path::Path::new("/"))
                {
                    args.root = args
                        .files
                        .first()
                        .map(std::path::Path::new)
                        .filter(|p| p.is_absolute())
                        .and_then(|p| if p.is_dir() { Some(p) } else { p.parent() })
                        .map(|p| p.to_string_lossy().into_owned())
                        .or_else(|| std::env::var("HOME").ok());
                }
            }
            grid::fonts(&cc.egui_ctx, settings.font.as_deref(), settings.font_weight);
            let mut input = input::Input::default();
            input.set_option_as_alt(settings.option_as_alt);
            Ok(Box::new(App {
                input,
                #[cfg(target_os = "macos")]
                menu: Some(menu::MenuBar::install(cc.egui_ctx.clone())?),
                #[cfg(target_os = "macos")]
                documents: Some(documents),
                config_error: if loaded.is_ok() { error } else { None },
                error: loaded.as_ref().err().map(|e| format!("{e:#}")),
                launch: loaded.ok().map(|config| bridge::Launch {
                    args,
                    config,
                    source,
                }),
                font: settings.font,
                font_weight: settings.font_weight,
                padding: settings.padding,
                size: settings.font_size,
                box_drawing: settings.box_drawing,
                motion: settings.motion && !settings::reduced_motion(),
                cursor: cursor::Cursor::new(settings.cursor),

                ..Default::default()
            }))
        }),
    )
}
#[derive(Default)]
struct App {
    #[cfg(target_os = "macos")]
    menu: Option<menu::MenuBar>,
    #[cfg(target_os = "macos")]
    documents: Option<objc2::rc::Retained<documents::Documents>>,
    padding: f32,
    scene: scene::Scene,
    launch: Option<bridge::Launch>,
    font: Option<String>,
    font_weight: u16,
    config_error: Option<String>,
    bridge: Option<Bridge>,
    input: input::Input,
    pending: VecDeque<Request>,
    lines: Vec<Option<LinePatch>>,
    cursor: cursor::Cursor,

    dims: (u16, u16),
    size: f32,
    motion: bool,
    box_drawing: bool,
    error: Option<String>,
    presented: Option<u64>,
    retained: Option<u64>,
    theme: Option<Theme>,
    done: bool,
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let screen = ctx.screen_rect();
        let mut grid = Grid::new(ctx, screen.shrink(self.padding), self.size);
        if let Some(launch) = self.launch.take() {
            self.dims = grid.size;
            match Bridge::start(launch, ctx.clone(), grid.size) {
                Ok(b) => self.bridge = Some(b),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(b) = &self.bridge {
            let frame = b.take();
            if let Some(settings) = frame.settings {
                match settings {
                    Ok(s) => {
                        if self.font != s.font || self.font_weight != s.font_weight {
                            grid::fonts(ctx, s.font.as_deref(), s.font_weight);
                            self.font_weight = s.font_weight;
                            self.font = s.font;
                        }
                        self.input.set_option_as_alt(s.option_as_alt);
                        self.padding = s.padding;
                        self.size = s.font_size;
                        self.box_drawing = s.box_drawing;
                        self.motion = s.motion && !settings::reduced_motion();
                        self.cursor = cursor::Cursor::new(s.cursor);
                        self.scene.settle();
                        self.config_error = None;
                        ctx.request_repaint();
                    }
                    Err(e) => self.config_error = Some(format!("{e:#}")),
                }
            }
            if frame.done {
                self.done = true;
            }
            if frame.error.is_some() {
                self.error = frame.error;
            }
            if let Some(rev) = frame.revision {
                if frame.base_revision.is_some() && frame.base_revision != self.retained {
                    self.pending.push_back(Request::Snapshot);
                } else {
                    self.retained = Some(rev);
                    if frame.base_revision.is_none() {
                        self.lines.clear();
                        self.cursor.reset();
                    }
                    if let Some(scene) = frame.scene {
                        self.input.wheel_lines = scene.wheel_lines;
                        self.lines.resize_with(scene.grid_size.1, || None);
                        self.scene.update(
                            ctx,
                            scene,
                            &self.lines,
                            self.motion && frame.base_revision.is_some(),
                        );
                    }
                    for (n, line) in frame.lines {
                        if let Some(row) = self.lines.get_mut(n) {
                            *row = Some(line);
                        } else {
                            self.pending.push_back(Request::Snapshot);
                            break;
                        }
                    }
                    if let Some(last) = self.presented.replace(rev) {
                        self.pending.push_back(Request::Presented(last));
                    }
                    ctx.request_repaint();
                }
            } else if let Some(rev) = self.presented.take() {
                self.pending.push_back(Request::Presented(rev));
            }
        }
        if self.done {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.menu {
            menu.drain(ctx, &mut self.pending, self.error.is_none());
        }
        if let Some(error) = &self.error {
            CentralPanel::default().show(ctx, |ui| {
                ui.heading("Revide could not continue");
                ui.label(error);
                if ui.button("Copy details").clicked() {
                    ctx.copy_text(error.clone());
                }
            });
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.pending.push_back(Action::Quit(false).into());
        }
        if self.dims != grid.size {
            self.dims = grid.size;
            self.pending
                .push_back(Request::Resize(self.dims.0, self.dims.1));
        }
        if let Some(theme) = ctx.input(|i| i.raw.system_theme) {
            if self.theme != Some(theme) {
                self.theme = Some(theme);
                use crossterm::event::TerminalAppearance;
                self.pending.push_back(
                    InputEvent::TerminalAppearance {
                        appearance: match theme {
                            Theme::Light => TerminalAppearance::Light,
                            Theme::Dark => TerminalAppearance::Dark,
                        },
                    }
                    .into(),
                );
            }
        }
        let (events, mods, dropped) =
            ctx.input(|i| (i.events.clone(), i.modifiers, i.raw.dropped_files.clone()));
        #[cfg(target_os = "macos")]
        if let Some(documents) = &self.documents {
            for path in documents.take(ctx) {
                self.pending.push_back(Action::OpenFile(path).into());
            }
        }
        for file in dropped {
            if let Some(file) = file
                .path
                .and_then(|p| p.into_os_string().into_string().ok())
            {
                self.pending.push_back(Action::OpenFile(file).into());
            }
        }
        if events
            .iter()
            .any(|e| matches!(e, Event::PointerButton { .. } | Event::WindowFocused(false)))
        {
            self.scene.settle();
            self.cursor.reset();
        }
        self.input
            .events(events, mods, &grid, &mut |r| self.pending.push_back(r));
        if let Some(b) = &self.bridge {
            while let Some(message) = self.pending.pop_front() {
                if let Err(e) = b.tx.try_send(message) {
                    self.pending.push_front(e.into_inner());
                    ctx.request_repaint();
                    break;
                }
            }
        }
        grid.box_drawing = self.box_drawing;
        let painter = ctx.layer_painter(LayerId::background());
        self.scene.paint(&painter, &grid, &self.lines);
        if self.lines.is_empty() {
            painter.text(
                screen.center(),
                Align2::CENTER_CENTER,
                "revide",
                FontId::monospace(28.),
                Color32::WHITE,
            );
        }

        if let Some(error) = &self.config_error {
            Area::new("revide-config-error".into())
                .order(Order::Foreground)
                .anchor(Align2::RIGHT_TOP, vec2(-12., 12.))
                .show(ctx, |ui| {
                    eframe::egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(420.);
                        ui.strong("Revide settings could not load");
                        ui.label(error);
                        ui.weak("Fix the file and save to retry.");
                    });
                });
        }
        self.cursor.paint(
            &painter,
            &grid,
            self.scene.caret(),
            &self.input.preedit,
            self.motion && !self.input.dragging(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn runtime_icon_has_the_same_inset_as_the_mac_bundle() {
        let image = window_icon();
        assert_eq!((image.width, image.height), (1024, 1024));
        let mut edges = (1024, 1024, 0, 0);
        for (i, pixel) in image.rgba.as_chunks::<4>().0.iter().enumerate() {
            if pixel[3] >= 128 {
                let (x, y) = (i % 1024, i / 1024);
                edges = (
                    edges.0.min(x),
                    edges.1.min(y),
                    edges.2.max(x),
                    edges.3.max(y),
                );
            }
        }
        assert_eq!(edges, (100, 100, 923, 923));
    }

    #[test]
    fn recovery_cannot_silently_replace_requested_files_or_root() {
        for args in [
            vec!["revide", "--resume", "demo.txt"],
            vec!["revide", "--resume", "-r", "/tmp"],
        ] {
            assert!(Options::try_parse_from(args).is_err());
        }
    }
}
