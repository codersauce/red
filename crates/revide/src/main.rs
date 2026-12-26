#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod accessibility;
mod associations;
#[cfg(test)]
mod benchmark;
mod blood;
mod bridge;
mod cursor;
mod dialog;
#[cfg(target_os = "macos")]
mod documents;
mod effects;
mod grid;
mod host;
mod input;
mod launcher;
#[cfg(target_os = "macos")]
mod login_path;
#[cfg(target_os = "macos")]
mod menu;
mod scene;
mod settings;
mod updates;
use bridge::{Bridge, Request};
use clap::Parser;
use dialog::Command as SettingsCommand;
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
    /// Request lower-latency presentation for this launch. May cause screen tearing.
    #[arg(long)]
    no_vsync: bool,
    /// Handle paths as a desktop launch.
    #[arg(long = "desktop")]
    desktop_launch: bool,
    /// Show the workspace chooser even from a shell, unless a path or --resume was given.
    #[arg(long)]
    chooser: bool,
    /// Open the desktop settings dialog at startup.
    #[arg(long)]
    settings: bool,
    /// Print the effective Revide settings and exit without a window.
    #[arg(long)]
    print_config: bool,
    /// Validate settings and language packs in this executable without opening a window.
    #[arg(long)]
    check_config: bool,
    #[arg(long, conflicts_with_all = ["root", "files"])]
    resume: bool,
    #[arg(short, long)]
    root: Option<String>,
    files: Vec<String>,
}
fn gpu_options(no_vsync: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    let mut config = eframe::egui_wgpu::WgpuConfiguration {
        desired_maximum_frame_latency: Some(1),
        ..Default::default()
    };
    if no_vsync {
        config.present_mode = wgpu::PresentMode::AutoNoVsync;
    }
    config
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

    // Resolve PATH before starting any worker threads or the native event loop.
    #[cfg(target_os = "macos")]
    if !opts.print_config && launcher::desktop_launch(false) {
        login_path::restore();
    }

    let mut args = Args::parse_from(["revide"]);
    args.files = opts.files;
    args.config_overrides = opts.desktop.config.clone();
    let source = settings::Source::new(opts.desktop);
    let loaded = source.load().map(Box::new);
    let settings = loaded
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e:#}"))
        .and_then(|config| source.settings(config));
    if opts.check_config {
        let check = settings.and_then(|_| {
            let (loaded, _, _) = red::startup::finalize_runtime_config(*loaded?)?;
            for diagnostic in &loaded.diagnostics {
                eprintln!("{}", diagnostic.format());
            }
            anyhow::ensure!(
                loaded.diagnostics.is_empty(),
                "configuration validation failed"
            );
            Ok(())
        });
        if let Err(error) = check {
            eprintln!("{error:#}");
            std::process::exit(2);
        }
        println!("config ok");
        return Ok(());
    }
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
    // A failed startup may already have entered this folder. Keep retries
    // relative to the original shell, even if Red changed its working directory.
    args.root = opts.root.map(|root| {
        std::path::absolute(&root)
            .ok()
            .and_then(|path| path.into_os_string().into_string().ok())
            .unwrap_or(root)
    });
    #[cfg(target_os = "macos")]
    let documents = documents::Documents::register();
    args.resume = opts.resume;
    let title = args
        .files
        .first()
        .map_or_else(|| "Revide".to_owned(), |p| format!("{p} — Revide"));
    let options = eframe::NativeOptions {
        wgpu_options: gpu_options(opts.no_vsync),
        centered: cfg!(windows) && !eframe::storage_dir("Revide").is_some_and(|p| p.exists()),
        viewport: ViewportBuilder::default()
            .with_inner_size([1100., 740.])
            .with_min_inner_size([320., 200.])
            .with_icon(window_icon())
            .with_title(title),
        ..Default::default()
    };
    host::run(
        "Revide",
        options,
        Box::new(move |cc| {
            let (settings, error) = match settings {
                Ok(s) => (s, None),
                Err(e) => (settings::Settings::default(), Some(e)),
            };
            let desktop = launcher::desktop_launch(opts.desktop_launch || opts.chooser);
            #[cfg(target_os = "macos")]
            args.files.extend(documents.take(&cc.egui_ctx));
            if args.root.is_none() && args.files.len() == 1 {
                let path = std::path::Path::new(&args.files[0]);
                if path.is_dir() {
                    launcher::Target::open(vec![std::path::absolute(path)?])?.apply(&mut args);
                }
            }
            let startup = launcher::startup(&args, opts.chooser, settings.remember_workspaces);
            let restoring = matches!(startup, launcher::Startup::Restore(_));
            let chooser = match startup {
                launcher::Startup::Choose => Some(dialog::Chooser::new(&cc.egui_ctx, &settings)),
                launcher::Startup::Restore(root) => {
                    args.root = Some(root);
                    None
                }
                launcher::Startup::Explicit => None,
            };
            if desktop && !args.resume && args.root.is_none() && !args.files.is_empty() {
                let files: Vec<_> = args.files.iter().map(std::path::PathBuf::from).collect();
                if files.iter().all(|p| p.is_absolute()) {
                    if let Ok(target) = launcher::Target::open(files) {
                        target.apply(&mut args);
                    }
                }
            }
            grid::fonts(&cc.egui_ctx, settings.font.as_deref(), settings.font_weight);
            let mut input = input::Input::default();
            if chooser.is_none() {
                input.set_option_as_alt(settings.option_as_alt);
            }
            let config_error = if loaded.is_ok() {
                error.map(|err| dialog::Problem::settings(&cc.egui_ctx, &err))
            } else {
                None
            };
            let mut app = App {
                updates: updates::Updates::start(),
                input,
                #[cfg(target_os = "macos")]
                menu: Some(menu::MenuBar::install(cc.egui_ctx.clone())?),
                #[cfg(target_os = "macos")]
                documents: Some(documents),
                config_error,
                source: Some(source),
                original_dir: std::env::current_dir().ok(),
                restoring,
                config_overrides: args.config_overrides.clone(),
                chooser,
                show_settings: opts.settings,
                motion: settings.motion && !settings::reduced_motion(),
                cursor: cursor::Cursor::new(settings.cursor.clone()),
                bleed: Default::default(),
                shows_blood: false,
                settings,

                ..Default::default()
            };
            app.prepare_launch(&cc.egui_ctx, args, loaded);
            Ok(app)
        }),
    )
}
#[derive(Default)]
struct App {
    updates: updates::Updates,
    #[cfg(target_os = "macos")]
    menu: Option<menu::MenuBar>,
    #[cfg(target_os = "macos")]
    documents: Option<objc2::rc::Retained<documents::Documents>>,
    settings: settings::Settings,
    source: Option<settings::Source>,
    original_dir: Option<std::path::PathBuf>,
    restoring: bool,
    config_overrides: Vec<String>,
    dialog: Option<dialog::SettingsWindow>,
    show_settings: bool,
    chooser: Option<dialog::Chooser>,
    scene: scene::Scene,
    surface_clear: Option<[f32; 4]>,
    launch: Option<bridge::Launch>,
    config_error: Option<dialog::Problem>,
    bridge: Option<Bridge>,
    input: input::Input,
    pending: VecDeque<Request>,
    lines: Vec<Option<LinePatch>>,
    cursor: cursor::Cursor,
    bleed: blood::Bleed,
    /// What the editor was told last about blood.
    shows_blood: bool,

    dims: (u16, u16),
    motion: bool,
    error: Option<dialog::Problem>,
    failed_open: Option<Box<Args>>,
    presented: Option<u64>,
    retained: Option<u64>,
    theme: Option<Theme>,
    done: bool,
}
impl App {
    fn prepare_launch(
        &mut self,
        ctx: &Context,
        args: Args,
        loaded: anyhow::Result<Box<red::config::LoadedConfig>>,
    ) {
        match loaded {
            Ok(config) => {
                self.launch = Some(bridge::Launch {
                    remember_workspace: self.settings.remember_workspaces,
                    args,
                    config,
                    source: self.source.clone().expect("settings source before launch"),
                });
                self.error = None;
            }
            Err(error) => {
                self.failed_open = Some(Box::new(args));
                self.error = Some(dialog::Problem::configuration(ctx, &error));
            }
        }
    }

    fn return_to_chooser(&mut self, ctx: &Context, warning: Option<String>) {
        self.bridge = None;
        self.bleed.clear();
        self.updates.reserved = false;
        self.updates.position = None;
        self.restoring = false;
        self.pending.clear();
        self.lines.clear();
        self.scene = scene::Scene::default();
        self.cursor = cursor::Cursor::new(self.settings.cursor.clone());
        self.input = input::Input::default();
        self.retained = None;
        self.presented = None;
        self.theme = None;
        self.failed_open = None;
        if let Some(dir) = &self.original_dir {
            if let Err(e) = std::env::set_current_dir(dir) {
                eprintln!("Could not restore launch directory: {e}");
            }
        }
        let mut args = Args::parse_from(["revide"]);
        args.config_overrides = self.config_overrides.clone();
        let source = self.source.as_ref().expect("settings source before launch");
        let loaded = source.load().map(Box::new);
        if let Ok(config) = &loaded {
            self.apply_settings(ctx, source.settings(config));
        }
        self.prepare_launch(ctx, args, loaded);
        let mut chooser = dialog::Chooser::new(ctx, &self.settings);
        if let Some(message) = warning {
            chooser.warn(message);
        }
        self.chooser = Some(chooser);
        ctx.send_viewport_cmd(ViewportCommand::Title("Revide".into()));
        ctx.request_repaint();
    }

    fn retry(&mut self, ctx: &Context) {
        let (Some(args), Some(source)) = (self.failed_open.take(), self.source.as_ref()) else {
            return;
        };
        let loaded = source.load().map(Box::new);
        if let Ok(config) = &loaded {
            self.apply_settings(ctx, source.settings(config));
        }
        self.bridge = None;
        self.pending.clear();
        self.prepare_launch(ctx, *args, loaded);
        ctx.request_repaint();
    }

    fn apply_settings(
        &mut self,
        ctx: &Context,
        update: anyhow::Result<settings::Settings>,
    ) -> bool {
        let mut fonts_changed = false;
        match update {
            Ok(s) => {
                fonts_changed =
                    self.settings.font != s.font || self.settings.font_weight != s.font_weight;
                if fonts_changed {
                    grid::fonts(ctx, s.font.as_deref(), s.font_weight);
                }
                if let Some(chooser) = &mut self.chooser {
                    if self.settings.default_directory != s.default_directory
                        || self.settings.remember_workspaces != s.remember_workspaces
                    {
                        chooser.reload(ctx, &s);
                    }
                } else if !self.embedded() {
                    self.input.set_option_as_alt(s.option_as_alt);
                }
                self.motion = s.motion && !settings::reduced_motion();
                self.cursor = cursor::Cursor::new(s.cursor.clone());
                self.bleed.clear();
                self.settings = s;
                self.scene.settle();
                self.config_error = None;
                ctx.request_repaint();
            }
            Err(e) => self.config_error = Some(dialog::Problem::settings(ctx, &e)),
        }
        if let Some(dialog) = &self.dialog {
            dialog.external_change(ctx, &self.settings, fonts_changed);
        }
        fonts_changed
    }

    fn notice(&mut self, ctx: &Context) -> Option<Rect> {
        if self.embedded() {
            return None;
        }
        let (rect, close) = self.config_error.as_mut()?.notice(ctx);
        if close {
            self.config_error = None;
        }
        Some(rect)
    }

    fn choose_workspace(&mut self, ctx: &Context, cmd: SettingsCommand, fonts_changed: bool) {
        let blocked = self.embedded();
        let chooser = self.chooser.as_mut().unwrap();
        // Route native menu actions before an editor exists. Never replay
        // launcher keystrokes or menu events into the first editor frame.
        while let Some(request) = self.pending.pop_front() {
            if matches!(request, Request::Restart) {
                self.updates.restart = true;
                self.done = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if let Request::Action(action) = request {
                match *action {
                    Action::Quit(_) => {
                        if !self.dialog.as_ref().is_some_and(|d| d.intercept_quit(ctx)) {
                            self.done = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                    }
                    Action::FilePicker if !blocked => chooser.browse(ctx, false),
                    Action::Yank if !blocked => ctx.send_viewport_cmd(ViewportCommand::RequestCopy),
                    Action::Delete if !blocked => {
                        ctx.send_viewport_cmd(ViewportCommand::RequestCut)
                    }
                    _ => {}
                }
            }
        }
        let mut target = None;
        #[cfg(target_os = "macos")]
        if !blocked {
            if let Some(documents) = &self.documents {
                let paths = documents.take(ctx);
                if !paths.is_empty() {
                    target = chooser.documents(paths);
                }
            }
        }
        if target.is_none() {
            target = chooser.show(ctx, &self.settings, &mut self.show_settings, blocked);
        }
        if let Some(dialog) = &self.dialog {
            dialog.show(ctx, cmd, fonts_changed);
            self.collect_closed(ctx);
        }
        if self.show_settings {
            ctx.request_repaint();
        }
        if let Some(target) = target {
            if let Some(launch) = &mut self.launch {
                target.apply(&mut launch.args);
                // Pick up edits saved while choosing, including a just-saved
                // desktop preference before the next watcher tick.
                if let Ok(loaded) = launch.source.load() {
                    *launch.config = loaded;
                }
                launch.remember_workspace = launch
                    .source
                    .settings(&launch.config)
                    .map_or(self.settings.remember_workspaces, |s| s.remember_workspaces);
            }
            self.chooser = None;
            self.input.set_option_as_alt(self.settings.option_as_alt);
            ctx.memory_mut(|m| m.stop_text_input());
            ctx.request_repaint();
        }
    }

    fn accepts_text(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.menu.as_ref().is_some_and(menu::MenuBar::pending)
            || self.documents.as_ref().is_some_and(|d| d.pending())
        {
            return false;
        }
        self.retained.is_some()
            && self.pending.is_empty()
            && self.dialog.is_none()
            && self.chooser.is_none()
            && self.error.is_none()
            && !self.show_settings
            && !self.done
            && !self.input.dragging()
            && self.input.preedit.is_empty()
    }

    fn embedded(&self) -> bool {
        self.dialog.as_ref().is_some_and(|w| w.embedded())
    }
    fn resume_editor(&mut self, ctx: &Context) {
        if self.chooser.is_some() {
            ctx.request_repaint();
            return;
        }
        self.input.set_option_as_alt(self.settings.option_as_alt);
        self.pending
            .push_back(Request::Focus(ctx.input(|i| i.focused)));
        ctx.request_repaint();
    }
    fn collect_closed(&mut self, ctx: &Context) {
        if self.dialog.as_ref().is_some_and(|d| d.closed()) {
            let window = self.dialog.take().unwrap();
            if let Some(chooser) = &mut self.chooser {
                chooser.focus_search();
                ctx.request_repaint();
            } else if window.embedded() {
                self.resume_editor(ctx);
            }
            if window.quit_after_close() {
                self.pending.push_back(Action::Quit(false).into());
            }
        }
    }
}
impl eframe::App for App {
    fn on_exit(&mut self) {
        if self.done && self.dialog.is_none() {
            self.updates.finish(self.settings.updates);
        }
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.surface_clear = None;
        let format = frame.wgpu_render_state().map(|state| state.target_format);
        let screen = ctx.screen_rect();
        let mut grid = Grid::new(
            ctx,
            screen.shrink(self.settings.padding),
            self.settings.font_size,
        );
        if let Some(launch) = self.launch.take_if(|_| self.chooser.is_none()) {
            self.dims = grid.size;
            match Bridge::start(launch, ctx.clone(), grid.size) {
                Ok(b) => {
                    self.bridge = Some(b);
                    self.shows_blood = false;
                }
                Err(e) => self.error = Some(dialog::Problem::editor(ctx, e.to_string(), None)),
            }
        }
        let mut frame = self.bridge.as_ref().map(Bridge::take).unwrap_or_default();
        if self.chooser.is_some() {
            // Until a workspace opens there is no editor thread watching settings.
            frame.settings = self.launch.as_mut().and_then(|l| l.source.reload());
            ctx.request_repaint_after(std::time::Duration::from_millis(400));
        }
        let fonts_changed = frame
            .settings
            .take()
            .is_some_and(|update| self.apply_settings(ctx, update));
        if self.bridge.is_some() {
            if matches!(frame.exit, Some(bridge::Exit::Chooser)) {
                self.return_to_chooser(ctx, None);
                return;
            }
            if frame.exit.is_some() {
                self.updates.restart = matches!(frame.exit, Some(bridge::Exit::Restart));
                self.done = true;
                if self
                    .dialog
                    .as_ref()
                    .is_some_and(|window| !window.intercept_quit(ctx))
                {
                    self.dialog = None;
                }
            }
            if let Some(error) = frame.error {
                if self.restoring && frame.failed_open.is_some() {
                    self.return_to_chooser(
                        ctx,
                        Some(format!("Could not reopen the previous project. {error}")),
                    );
                    return;
                }
                self.failed_open = frame.failed_open;
                self.error = Some(dialog::Problem::editor(
                    ctx,
                    error,
                    self.failed_open.as_deref(),
                ));
            }
            if let Some(rev) = frame.revision {
                if frame.base_revision.is_some() && frame.base_revision != self.retained {
                    self.pending.push_back(Request::Snapshot);
                } else {
                    self.updates.position = frame.update_position;
                    let events = frame.bleeding.take(std::time::Instant::now());
                    let bleeds = self.motion && blood::Bleed::takes_cut(&events);
                    if let Some(scene) = &frame.scene {
                        self.bleed.calm = scene.calm_blood;
                    }
                    // Blood starts from the colors of the page before.
                    if self.motion && !events.is_empty() {
                        let now = ctx.input(|i| i.time);
                        self.bleed
                            .start(events, &grid, &self.lines, self.scene.fill(), now);
                    }
                    self.retained = Some(rev);
                    if frame.base_revision.is_none() {
                        self.lines.clear();
                        self.cursor.reset();
                    }
                    // Only an edit can delete text. Skip the copy otherwise.
                    let before = frame
                        .scene
                        .as_ref()
                        .and_then(|next| next.viewport.as_ref())
                        .zip(self.scene.viewport())
                        .filter(|(next, old)| {
                            self.motion
                                && frame.base_revision.is_some()
                                && self.cursor.watches_edits()
                                && !bleeds
                                && next.buffer == old.buffer
                                && next.revision != old.revision
                        })
                        .map(|(_, old)| (old.clone(), self.lines.clone()));
                    if let Some(scene) = frame.scene {
                        self.bleed.stay_in(scene.bleeds_in);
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
                    if let Some((view, lines)) = before {
                        let now = ctx.input(|i| i.time);
                        let mode = self.scene.caret().map(|caret| caret.mode);
                        if let Some((after, mode)) = self.scene.page(&grid, &self.lines).zip(mode) {
                            let before = effects::Page::new(&grid, &lines, after.background, &view);
                            self.cursor.edited(&before, &after, mode, now);
                        }
                    }
                    self.presented = Some(rev);
                }
            }
        }
        self.collect_closed(ctx);
        // A Red command such as :wq can end the session directly. Keep
        // Settings alive long enough to resolve any outstanding edits.
        if self.done && self.dialog.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        let embedded = self.embedded();
        let update_settings = std::mem::take(&mut self.updates.general);
        let mut cmd = if ctx
            .input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Comma))
        {
            SettingsCommand::Embedded
        } else if std::mem::take(&mut self.show_settings)
            || ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma))
        {
            SettingsCommand::Open
        } else {
            SettingsCommand::None
        };
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.menu {
            menu.enable_close_project(
                self.bridge.is_some() && self.error.is_none() && !embedded && !self.done,
            );
            menu.drain(
                ctx,
                &mut self.pending,
                self.error.is_none(),
                embedded,
                &mut cmd,
            );
        }
        if let Some(error) = &mut self.error {
            match error.screen(ctx, self.failed_open.is_some()) {
                Some(dialog::Recovery::Retry) => self.retry(ctx),
                Some(dialog::Recovery::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                None => {}
            }
            return;
        }
        let opening = matches!(cmd, SettingsCommand::Open | SettingsCommand::Embedded);
        if opening {
            if self.dialog.is_none() {
                if let Some(source) = &self.source {
                    let dark =
                        ctx.input(|i| i.raw.system_theme.or(self.theme) == Some(Theme::Dark));
                    let page = if self.chooser.is_some() || update_settings {
                        dialog::Page::General
                    } else {
                        dialog::Page::Motion
                    };
                    match dialog::SettingsWindow::new(ctx, source, &self.settings, dark, page) {
                        Ok(d) => self.dialog = Some(d),
                        Err(e) => self.config_error = Some(dialog::Problem::settings(ctx, &e)),
                    }
                }
            }
            if let Some(window) = &self.dialog {
                window.present(ctx, cmd == SettingsCommand::Embedded);
                if window.embedded() && !embedded {
                    self.scene.settle();
                    self.cursor.reset();
                    self.input = input::Input::default();
                    self.pending.push_back(Request::Focus(false));
                } else if !window.embedded() && embedded {
                    self.resume_editor(ctx);
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.embedded() || self.done {
                cmd = SettingsCommand::Close;
            } else {
                self.pending.push_back(Action::Quit(false).into());
            }
        }
        self.updates
            .poll(ctx, self.settings.updates, frame.check_updates);
        if frame.restart_blocked {
            self.updates.blocked = Some("Finish the active agent turn before restarting.".into());
            updates::request_check(ctx);
        }
        if self.updates.take_close_settings()
            && self.dialog.is_some()
            && cmd == SettingsCommand::None
        {
            cmd = SettingsCommand::Close;
        }
        let reserve = self.updates.hint().is_some();
        if self.bridge.is_some() && reserve != self.updates.reserved {
            self.updates.reserved = reserve;
            self.pending.push_back(Request::UpdateHint(reserve));
        }
        let shows_blood = self.motion && !self.embedded() && !self.lines.is_empty();
        if self.bridge.is_some() && shows_blood != self.shows_blood {
            self.shows_blood = shows_blood;
            self.pending.push_back(Request::ShowsBlood(shows_blood));
        }
        let mut notices = if self.dialog.is_none() && !self.done {
            self.updates.show(
                ctx,
                &grid,
                self.chooser.is_some(),
                self.settings.updates,
                &mut self.pending,
                &mut self.show_settings,
            )
        } else {
            Vec::new()
        };
        notices.extend(self.notice(ctx));
        if self.chooser.is_some() {
            self.choose_workspace(ctx, cmd, fonts_changed);
            return;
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
        if !self.embedded() && !opening && !self.done {
            #[cfg(not(target_os = "macos"))]
            if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::W)) {
                self.pending.push_back(Request::CloseProject);
            }
            let (mut events, mods, dropped) =
                ctx.input(|i| (i.events.clone(), i.modifiers, i.raw.dropped_files.clone()));
            for rect in notices.into_iter().filter(|_| !self.input.dragging()) {
                // Pointer actions on the notice must never reposition Red's cursor.
                let hovering =
                    ctx.input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p)));
                events.retain(|event| match event {
                    Event::PointerMoved(p) | Event::PointerButton { pos: p, .. } => {
                        !rect.contains(*p)
                    }
                    Event::MouseWheel { .. } => !hovering,
                    _ => true,
                });
            }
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
        }
        if let Some(d) = &self.dialog {
            self.pending.retain(|r| !matches!(r,Request::Action(a) if matches!(**a,Action::Quit(false)) && d.intercept_quit(ctx)));
        }
        if let Some(b) = &self.bridge {
            while let Some(message) = self.pending.pop_front() {
                if let Err(e) = b.tx.try_send(message) {
                    self.pending.push_front(e.into_inner());
                    ctx.request_repaint();
                    break;
                }
            }
        }
        grid.box_drawing = self.settings.box_drawing;
        let painter = ctx.layer_painter(LayerId::background());
        // Eframe shares the app's clear color with the settings viewport.
        let surface = format;
        let format = format.filter(|_| self.dialog.is_none());
        if self.embedded() {
            // Nothing moves behind a dialog, and old blood is no news after it.
            self.bleed.clear();
        }
        let bleeding = self.bleed.is_moving();
        self.scene.images_later = bleeding;
        if bleeding {
            // Words are drawn on top of the blood, so their lines must be at rest.
            self.scene.settle();
        }
        self.surface_clear = self.scene.paint(&painter, &grid, &self.lines, format);
        if self.lines.is_empty() {
            painter.text(
                screen.center(),
                Align2::CENTER_CENTER,
                "revide",
                FontId::monospace(28.),
                Color32::WHITE,
            );
        }

        if let Some(dialog) = &self.dialog {
            let block = dialog.embedded();
            dialog.show(ctx, cmd, fonts_changed);
            self.collect_closed(ctx);
            if block {
                return;
            }
        }
        self.scene.accessibility(ctx, &grid, &self.lines);
        self.bleed.paint(
            &painter,
            &grid,
            &self.lines,
            self.scene.fill(),
            surface,
            ctx.input(|i| i.time),
        );
        if bleeding {
            // Blood flows behind pictures.
            self.scene.paint_images(&painter, &grid);
        }
        self.cursor.paint(
            &painter,
            &grid,
            self.scene.caret(),
            &self.input.preedit,
            self.scene.page(&grid, &self.lines),
            self.motion && !self.input.dragging(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsynchronized_presentation_is_opt_in_and_keeps_the_queue_limit() {
        for (args, mode) in [
            (vec!["revide"], wgpu::PresentMode::AutoVsync),
            (vec!["revide", "--no-vsync"], wgpu::PresentMode::AutoNoVsync),
        ] {
            let options = gpu_options(Options::parse_from(args).no_vsync);
            assert_eq!(options.present_mode, mode);
            assert_eq!(options.desired_maximum_frame_latency, Some(1));
        }
    }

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
