//! Keep eframe's app integration, including its viewport and renderer.
use super::{dispatch, fonts, is_lab_key, paint, Lab, WgpuConfiguration, SIZE};
use eframe::{egui, EframeWinitApplication, NativeOptions, UserEvent};
use std::{cell::OnceCell, rc::Rc, time::Duration};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    window::WindowId,
};

pub(super) fn run(config: WgpuConfiguration, control: bool) -> eframe::Result {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let opts = NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(SIZE),
        centered: true,
        persist_window: false,
        persistence_path: Some(std::env::current_dir().unwrap().join("egui-lab.ron")),
        wgpu_options: config,
        ..Default::default()
    };
    let editor = Rc::new(OnceCell::new());
    let share = editor.clone();
    let app = eframe::create_native(
        "Revide egui",
        opts,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            fonts(&ctx);
            let lab = Lab::new(move || wake(&ctx, control));
            if !control {
                let _ = share.set(lab.clone());
            }
            Ok(Box::new(Grid {
                lab,
                control,
                last: None,
            }))
        }),
        &event_loop,
    );
    event_loop.run_app(&mut Host { app, editor })?;
    Ok(())
}

fn wake(ctx: &egui::Context, control: bool) {
    if control {
        ctx.request_repaint();
    } else {
        // egui 0.32 schedules a second pass for a zero-delay request.
        // A positive delay shorter than predicted_dt wakes once.
        ctx.request_repaint_after(Duration::from_micros(1));
    }
}

struct Grid {
    lab: Lab,
    control: bool,
    last: Option<u64>,
}

impl eframe::App for Grid {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let frame = self.lab.snapshot();
        if self.control {
            // Revide takes the pending frame before processing this pass's
            // input and requests another pass to acknowledge a new frame.
            ctx.input(|i| {
                for event in &i.events {
                    if let egui::Event::Text(text) = event {
                        for ch in text.chars().filter(|c| is_lab_key(*c)) {
                            self.lab.send(ch);
                        }
                    }
                }
            });
            if let Some(next) = &frame {
                if self.last.replace(next.seq) != Some(next.seq) {
                    ctx.request_repaint();
                }
            }
        }
        if let Some(frame) = frame {
            paint(ctx, &frame);
        }
    }
}

struct Host {
    app: EframeWinitApplication<'static>,
    editor: Rc<OnceCell<Lab>>,
}

impl ApplicationHandler<UserEvent> for Host {
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.editor.get().is_some_and(|lab| dispatch(lab, &event)) {
            return;
        }
        self.app.window_event(el, id, event);
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.app.resumed(el)
    }
    fn suspended(&mut self, el: &ActiveEventLoop) {
        self.app.suspended(el)
    }
    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        self.app.new_events(el, cause)
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        self.app.user_event(el, event)
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.app.about_to_wait(el)
    }
    fn exiting(&mut self, el: &ActiveEventLoop) {
        self.app.exiting(el)
    }
}

#[test]
fn optimized_wake_needs_one_pass() {
    for control in [false, true] {
        let ctx = egui::Context::default();
        let run = || {
            let _ = ctx.run(egui::RawInput::default(), |_| {});
        };
        // Drain startup repaints.
        for _ in 0..3 {
            run();
        }
        assert!(!ctx.has_requested_repaint());
        wake(&ctx, control);
        assert!(ctx.has_requested_repaint());
        run();
        assert_eq!(ctx.has_requested_repaint(), control);
        run();
        assert!(!ctx.has_requested_repaint());
    }
}
