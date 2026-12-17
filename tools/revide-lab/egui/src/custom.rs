//! Standalone winit event loop. The editor worker requests a redraw only
//! after publishing. No periodic repaint, spin waiting or GUI-thread sleep.
use super::{dispatch, fonts, paint, Lab, WgpuConfiguration, SIZE};
use eframe::{
    egui::{Context, ViewportId},
    egui_wgpu::winit::Painter,
};
use std::{num::NonZeroU32, sync::Arc};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

pub(super) fn run(config: WgpuConfiguration) -> eframe::Result {
    let el = EventLoop::new()?;
    let proxy = el.create_proxy();
    el.run_app(&mut App {
        config,
        proxy,
        grid: None,
    })?;
    Ok(())
}

struct App {
    proxy: EventLoopProxy<()>,
    config: WgpuConfiguration,
    grid: Option<Grid>,
}

struct Grid {
    window: Arc<Window>,
    ctx: Context,
    painter: Painter,
    input: egui_winit::State,
    lab: Lab,
}

impl Grid {
    fn new(
        el: &ActiveEventLoop,
        config: WgpuConfiguration,
        proxy: EventLoopProxy<()>,
    ) -> eframe::Result<Self> {
        let attrs = Window::default_attributes()
            .with_title("Revide egui-winit")
            .with_inner_size(LogicalSize::new(SIZE[0], SIZE[1]));
        let window = Arc::new(el.create_window(attrs)?);
        let ctx = Context::default();
        fonts(&ctx);
        let mut painter =
            pollster::block_on(Painter::new(ctx.clone(), config, 1, None, false, true));
        pollster::block_on(painter.set_window(ViewportId::ROOT, Some(window.clone())))?;
        let input = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            window.theme(),
            painter.max_texture_side(),
        );
        // winit 0.30 on macOS dispatches Window::request_redraw synchronously
        // to the main thread. A proxy lets Red publish while the GPU is busy.
        let lab = Lab::new(move || {
            let _ = proxy.send_event(());
        });
        Ok(Self {
            window,
            ctx,
            painter,
            input,
            lab,
        })
    }

    fn redraw(&mut self) {
        let Some(frame) = self.lab.snapshot() else {
            return;
        };
        let raw = self.input.take_egui_input(&self.window);
        let output = self.ctx.run(raw, |ctx| paint(ctx, &frame));
        let meshes = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        self.window.pre_present_notify();
        self.painter.paint_and_update_textures(
            ViewportId::ROOT,
            output.pixels_per_point,
            [0.0, 0.0, 0.0, 1.0],
            &meshes,
            &output.textures_delta,
            Vec::new(),
        );
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.grid.is_none() {
            self.grid = Some(
                Grid::new(el, self.config.clone(), self.proxy.clone())
                    .expect("initialize winit and egui-wgpu"),
            );
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, (): ()) {
        if let Some(grid) = &self.grid {
            grid.window.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(grid) = self.grid.as_mut() else {
            return;
        };
        if dispatch(&grid.lab, &event) {
            return;
        }
        let _ = grid.input.on_window_event(&grid.window, &event);
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => grid.redraw(),
            WindowEvent::Resized(size) => {
                if let (Some(w), Some(h)) =
                    (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                {
                    grid.painter.on_window_resized(ViewportId::ROOT, w, h);
                    grid.window.request_redraw();
                }
            }
            _ => {}
        }
    }
}
