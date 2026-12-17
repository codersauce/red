//! Deliver simple text to Red without first submitting the previous scene.
//! Eframe still owns window creation, every other event, and all rendering.
use crate::{accessibility, input, scene::pacing, App, Request};
use eframe::{egui, UserEvent};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, Ime, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, PhysicalKey},
    window::WindowId,
};

struct Root {
    app: RefCell<App>,
    ctx: egui::Context,
    updated: Cell<bool>,
}

struct View(Rc<Root>);

impl eframe::App for View {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        let app = self.0.app.borrow();
        app.surface_clear
            .unwrap_or_else(|| app.clear_color(visuals))
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.updated.set(true);
        // Reset animation demand even when a chooser or error replaces the grid.
        pacing::begin(ctx);
        self.0.app.borrow_mut().update(ctx, frame);
    }

    fn on_exit(&mut self) {
        self.0.app.borrow_mut().on_exit();
    }
}

type Create = Box<
    dyn FnOnce(
        &eframe::CreationContext<'_>,
    ) -> Result<App, Box<dyn std::error::Error + Send + Sync>>,
>;

pub fn run(name: &str, options: eframe::NativeOptions, create: Create) -> eframe::Result {
    let events = EventLoop::with_user_event().build()?;
    let root = OnceCell::new();
    let pace_scroll = cfg!(target_os = "macos")
        && options.wgpu_options.present_mode == wgpu::PresentMode::AutoVsync;
    let native = eframe::create_native(
        name,
        options,
        Box::new(|cc| {
            let window = Rc::new(Root {
                app: RefCell::new(create(cc)?),
                ctx: cc.egui_ctx.clone(),
                updated: Cell::new(false),
            });
            root.set(window.clone()).ok().expect("one Revide root");
            Ok(Box::new(View(window)))
        }),
        &events,
    );
    events.run_app(&mut Host {
        native,
        root: &root,
        keys: Keys {
            scroll: pace_scroll.then(ScrollPacing::default),
            ..Keys::default()
        },
    })?;
    Ok(())
}

struct Host<'a> {
    native: eframe::EframeWinitApplication<'a>,
    root: &'a OnceCell<Rc<Root>>,
    keys: Keys,
}

#[derive(Default)]
struct Keys {
    editor: Option<WindowId>,
    queued: bool,
    composing: bool,
    pressed: HashSet<PhysicalKey>,
    first_sent: Option<Instant>,
    scroll: Option<ScrollPacing>,
}

const KEY_GRACE: Duration = Duration::from_millis(4);

/// During rapid navigation a synchronized Metal draw can block input waiting
/// for a drawable. A recent slow root paint is a hint, not proof of a stall.
#[derive(Default)]
struct ScrollPacing {
    latest: Option<(char, Instant)>,
    repeating: bool,
    drawn: Option<Instant>,
    slow: Option<Instant>,
}

impl ScrollPacing {
    const RECENT: Duration = Duration::from_millis(25);
    const GAP: Duration = Duration::from_millis(8);

    fn key(&mut self, ch: char, at: Instant) {
        self.repeating = self
            .latest
            .is_some_and(|(prev, t)| prev == ch && at - t < Self::RECENT);
        self.latest = Some((ch, at));
    }

    fn after_draw(&mut self, start: Instant, end: Instant) {
        self.drawn = Some(end);
        if end - start > pacing::FRAME {
            self.slow = Some(end);
        }
    }

    fn retry(&self, now: Instant, published: impl FnOnce() -> Option<Instant>) -> Option<Instant> {
        let minimum = self.drawn? + Self::GAP;
        let cap = minimum + KEY_GRACE;
        if !self.repeating || now >= cap || now >= self.slow? + Self::RECENT {
            return None;
        }
        let (_, key) = self.latest?;
        // A newer key can join the unread scroll. Keep the upper bound
        // anchored to the previous draw so more keys cannot starve painting.
        let deadline = if published()? < key {
            (key + KEY_GRACE).clamp(minimum, cap)
        } else {
            minimum
        };
        (now < deadline).then_some(deadline)
    }
}

impl Keys {
    /// An animation timer can fire while Red is handling the key. Let its
    /// publication preempt the timer, but never block the event loop or
    /// extend a stale animation's deadline for another key.
    fn animation_retry(&self, id: WindowId, root: &Root, now: Instant) -> Option<UserEvent> {
        // About half one 120 Hz interval. A slow command must not stall motion.
        let sent = self.first_sent?;
        if self.editor != Some(id) || self.queued || self.composing {
            return None;
        }
        let app = root.app.borrow();
        if !pacing::animating(&root.ctx) || !app.accepts_text() {
            return None;
        }
        let bridge = app.bridge.as_ref()?;
        let scroll = self.scroll.as_ref().and_then(|scroll| {
            scroll.retry(now, || {
                if root.ctx.input(|i| i.viewport().fullscreen == Some(true)) {
                    return None;
                }
                bridge.scroll_published(&app.scene, app.retained)
            })
        });
        let when = scroll.or_else(|| {
            let when = sent + KEY_GRACE;
            (now < when && bridge.can_yield_animation(sent)).then_some(when)
        })?;
        let viewport_id = egui::ViewportId::ROOT;
        Some(UserEvent::RequestRepaint {
            viewport_id,
            when,
            cumulative_pass_nr: root.ctx.cumulative_pass_nr_for(viewport_id),
        })
    }

    fn consume(&mut self, id: WindowId, event: &WindowEvent, root: &Root) -> bool {
        if self.editor != Some(id) {
            return false;
        }
        match event {
            WindowEvent::RedrawRequested => return false,
            WindowEvent::Focused(false) => {
                self.composing = false;
                self.pressed.clear();
            }
            // macOS need not send Disabled after a commit. A hidden IME
            // cursor can still have an active preedit string.
            // Always let egui drain the IME event before routing another key.
            WindowEvent::Ime(ime) => {
                self.composing = match ime {
                    // Linux can enable the input method on focus. Like
                    // egui-winit, wait for preedit to start composition.
                    Ime::Enabled if cfg!(target_os = "linux") => self.composing,
                    Ime::Enabled => true,
                    Ime::Preedit(text, _) => !text.is_empty(),
                    Ime::Commit(_) | Ime::Disabled => false,
                };
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                let text =
                    plain_text(&event.logical_key, event.text.as_deref()).filter(|_| !is_synthetic);
                if self.key(root, event.physical_key, event.state, event.repeat, text) {
                    return true;
                }
            }
            _ => {}
        }
        // A later key must not overtake mouse input, a shortcut, a focus
        // change or a key which could not enter the bounded editor queue.
        self.queued = true;
        if let Some(scroll) = &mut self.scroll {
            *scroll = ScrollPacing::default();
        }
        false
    }

    fn key(
        &mut self,
        root: &Root,
        physical: PhysicalKey,
        state: ElementState,
        repeat: bool,
        text: Option<char>,
    ) -> bool {
        // Never hide the release for a press that egui saw: it uses key-down
        // state to infer repeats. Once a repeat falls back, its release must too.
        let held = self.pressed.remove(&physical);
        if state == ElementState::Released {
            return held;
        }
        if self.queued || self.composing || (repeat && !held) {
            return false;
        }
        let sent = Instant::now();
        if let Some(ch) = text.filter(|&ch| root.send(ch, repeat)) {
            self.first_sent.get_or_insert(sent);
            if let Some(scroll) = &mut self.scroll {
                scroll.key(ch, sent);
            }
            self.pressed.insert(physical);
            return true;
        }
        false
    }
}

fn plain_text(key: &Key, text: Option<&str>) -> Option<char> {
    if matches!(key, Key::Named(winit::keyboard::NamedKey::Space)) && text == Some(" ") {
        return Some(' ');
    }
    let Key::Character(logical) = key else {
        return None;
    };
    let text = text?;
    if text.len() != 1 || text != logical.as_str() {
        return None;
    }
    let ch = text.as_bytes()[0];
    ch.is_ascii_graphic().then_some(char::from(ch))
}

impl Root {
    // AccessKit represents the editor itself as a focused text input.
    // Only another widget should divert a plain key to egui.
    fn widget_owns_input(&self) -> bool {
        self.ctx.memory(|m| {
            m.focused()
                .is_some_and(|id| id != accessibility::document_id())
        })
    }

    fn send(&self, ch: char, repeat: bool) -> bool {
        let app = self.app.borrow();
        if !app.accepts_text()
            || self.widget_owns_input()
            || !self.ctx.input(|i| i.focused && i.modifiers.is_none())
        {
            return false;
        }
        app.bridge
            .as_ref()
            .is_some_and(|b| b.tx.try_send(input::text(ch, repeat)).is_ok())
    }

    fn after_draw(&self) {
        let mut app = self.app.borrow_mut();
        let Some(rev) = app.presented.take() else {
            return;
        };
        let Some(bridge) = &app.bridge else { return };
        if !app.pending.is_empty()
            || matches!(
                bridge.tx.try_send(Request::Presented(rev)),
                Err(tokio::sync::mpsc::error::TrySendError::Full(_))
            )
        {
            app.pending.push_back(Request::Presented(rev));
            self.ctx.request_repaint();
        }
    }
}

impl ApplicationHandler<UserEvent> for Host<'_> {
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(root) = self.root.get() {
            if self.keys.consume(id, &event, root) {
                return;
            }
            if matches!(event, WindowEvent::RedrawRequested) {
                if let Some(retry) = self.keys.animation_retry(id, root, Instant::now()) {
                    // Merging into an unread frame need not send a new wake.
                    // Arm eframe's deadline directly, without acknowledging a draw.
                    self.native.user_event(el, retry);
                    return;
                }
            }
        }
        let paint = (self.keys.scroll.is_some() && matches!(event, WindowEvent::RedrawRequested))
            .then(Instant::now);
        self.native.window_event(el, id, event);
        // Only a root paint invokes App::update. Settings has a separate
        // viewport callback. Acknowledge after the renderer returns.
        if let Some(root) = self.root.get().filter(|r| r.updated.replace(false)) {
            if let (Some(start), Some(scroll)) = (paint, &mut self.keys.scroll) {
                scroll.after_draw(start, Instant::now());
            }
            self.keys.editor = Some(id);
            self.keys.queued = false;
            self.keys.first_sent = None;
            root.after_draw();
        }
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.native.resumed(el)
    }
    fn suspended(&mut self, el: &ActiveEventLoop) {
        self.native.suspended(el)
    }
    fn new_events(&mut self, el: &ActiveEventLoop, cause: StartCause) {
        self.native.new_events(el, cause)
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        self.native.user_event(el, event)
    }
    fn device_event(&mut self, el: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.native.device_event(el, id, event)
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.native.about_to_wait(el)
    }
    fn exiting(&mut self, el: &ActiveEventLoop) {
        self.native.exiting(el)
    }
    fn memory_warning(&mut self, el: &ActiveEventLoop) {
        self.native.memory_warning(el)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Bridge;
    use red::headless::{InputEvent, KeyCode, KeyKind};
    use winit::event::ElementState::{Pressed, Released};
    use winit::keyboard::{KeyCode as Physical, NamedKey};

    const A: PhysicalKey = PhysicalKey::Code(Physical::KeyA);

    fn editor(capacity: usize) -> (Root, tokio::sync::mpsc::Receiver<Request>) {
        let (bridge, rx) = Bridge::test_channel(capacity);
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let root = Root {
            app: RefCell::new(App {
                bridge: Some(bridge),
                retained: Some(5),
                ..Default::default()
            }),
            ctx,
            updated: Cell::default(),
        };
        (root, rx)
    }

    #[test]
    fn only_single_unambiguous_printable_keys_can_bypass_egui() {
        let logical = Key::Character("a".into());
        assert_eq!(plain_text(&logical, Some("a")), Some('a'));
        for text in [None, Some("á"), Some("ab"), Some("A")] {
            assert_eq!(plain_text(&logical, text), None);
        }
        assert_eq!(
            plain_text(&Key::Named(NamedKey::Space), Some(" ")),
            Some(' ')
        );
        assert_eq!(plain_text(&Key::Named(NamedKey::Space), Some("x")), None);
        assert_eq!(plain_text(&Key::Named(NamedKey::Enter), Some("\r")), None);
        assert_eq!(plain_text(&Key::Dead(None), Some("a")), None);
        assert_eq!(plain_text(&Key::Character("é".into()), Some("é")), None);
    }

    #[test]
    fn direct_press_and_repeat_each_send_once_and_own_the_release() {
        let (root, mut rx) = editor(2);
        let mut keys = Keys::default();
        assert!(!keys.key(&root, A, Pressed, true, Some('a')));
        for (repeat, expected) in [(false, KeyKind::Press), (true, KeyKind::Repeat)] {
            assert!(keys.key(&root, A, Pressed, repeat, Some('a')));
            let Request::Input(InputEvent::Key {
                code,
                modifiers,
                key_kind,
            }) = rx.try_recv().unwrap()
            else {
                panic!("expected editor key")
            };
            assert_eq!(code, KeyCode::Character('a'));
            assert!(modifiers.is_empty());
            assert_eq!(key_kind, expected);
        }
        assert!(keys.key(&root, A, Released, false, None));
        assert!(!keys.key(&root, A, Released, false, None));
        assert!(rx.is_empty());
    }

    #[test]
    fn composition_focus_shortcuts_and_older_events_keep_the_normal_route() {
        let (root, mut rx) = editor(1);
        let id = WindowId::dummy();
        let mut keys = Keys::default();
        assert!(!keys.consume(id, &WindowEvent::Ime(Ime::Enabled), &root));
        assert!(
            !keys.composing,
            "a child viewport must not alter editor state"
        );
        keys.editor = Some(id);
        keys.consume(id, &WindowEvent::Ime(Ime::Enabled), &root);
        assert!(!keys.key(&root, A, Pressed, false, Some('a')));
        keys.queued = false;
        if cfg!(target_os = "linux") {
            assert!(keys.key(&root, A, Pressed, false, Some('a')));
            assert!(keys.key(&root, A, Released, false, None));
            assert!(matches!(rx.try_recv(), Ok(Request::Input(_))));
        } else {
            assert!(!keys.key(&root, A, Pressed, false, Some('a')));
        }
        keys.consume(id, &WindowEvent::Ime(Ime::Disabled), &root);
        assert!(
            !keys.key(&root, A, Pressed, false, Some('a')),
            "IME input is queued"
        );
        keys.queued = false;
        for (focused, modifiers) in [
            (false, egui::Modifiers::NONE),
            (true, egui::Modifiers::ALT),
            (true, egui::Modifiers::COMMAND),
            (true, egui::Modifiers::CTRL),
            (true, egui::Modifiers::SHIFT),
        ] {
            let _ = root.ctx.run(
                egui::RawInput {
                    focused,
                    modifiers,
                    ..Default::default()
                },
                |_| {},
            );
            assert!(!keys.key(&root, A, Pressed, false, Some('a')));
        }
        let _ = root.ctx.run(Default::default(), |_| {});
        root.app.borrow_mut().show_settings = true;
        assert!(!root.send('a', false));
        root.app.borrow_mut().show_settings = false;
        root.app.borrow_mut().pending.push_back(Request::Snapshot);
        assert!(!root.send('a', false));
        assert!(rx.is_empty());
    }

    #[test]
    fn document_focus_accepts_editor_text_but_widget_focus_does_not() {
        let (root, mut rx) = editor(1);
        root.ctx
            .memory_mut(|m| m.request_focus(accessibility::document_id()));
        assert!(root.ctx.wants_keyboard_input());
        assert!(root.send('a', false));
        assert!(rx.try_recv().is_ok());
        root.ctx
            .memory_mut(|m| m.request_focus(egui::Id::new("settings-search")));
        assert!(!root.send('b', false));
        assert!(rx.is_empty());
    }

    #[test]
    fn commit_and_cancel_end_composition_after_the_normal_pass() {
        for end in [
            Ime::Commit("é".into()),
            Ime::Preedit(String::new(), None),
            Ime::Preedit(String::new(), Some((0, 0))),
        ] {
            let (root, mut rx) = editor(1);
            let id = WindowId::dummy();
            let mut keys = Keys {
                editor: Some(id),
                ..Default::default()
            };
            keys.consume(id, &WindowEvent::Ime(Ime::Enabled), &root);
            keys.consume(id, &WindowEvent::Ime(Ime::Preedit("e".into(), None)), &root);
            // A second enable must not cancel composition.
            keys.consume(id, &WindowEvent::Ime(Ime::Enabled), &root);
            keys.queued = false;
            assert!(
                !keys.key(&root, A, Pressed, false, Some('a')),
                "preedit with hidden caret"
            );
            keys.consume(id, &WindowEvent::Ime(end), &root);
            assert!(!keys.key(&root, A, Pressed, false, Some('a')));
            keys.queued = false;
            assert!(keys.key(&root, A, Pressed, false, Some('a')));
            assert!(rx.try_recv().is_ok());
        }
    }

    #[test]
    fn scroll_deadline_needs_recent_pressure_and_never_drifts_with_new_input() {
        let mut scroll = ScrollPacing::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        scroll.key('j', at(0));
        scroll.after_draw(at(1), at(2));
        scroll.key('j', at(4));
        assert!(scroll.retry(at(6), || Some(at(5))).is_none());

        scroll.after_draw(at(0), at(10));
        scroll.key('j', at(12));
        assert_eq!(scroll.retry(at(14), || Some(at(13))), Some(at(18)));
        assert!(scroll.retry(at(14), || None).is_none());
        scroll.key('j', at(17));
        assert_eq!(scroll.retry(at(18), || Some(at(13))), Some(at(21)));
        assert!(scroll.retry(at(18), || Some(at(18))).is_none());
        scroll.key('j', at(20));
        assert_eq!(scroll.retry(at(21), || Some(at(19))), Some(at(22)));
        assert!(scroll.retry(at(22), || Some(at(19))).is_none());

        scroll.after_draw(at(28), at(29));
        scroll.key('k', at(30));
        assert!(scroll.retry(at(32), || Some(at(31))).is_none());
        scroll.key('k', at(33));
        assert!(scroll.retry(at(35), || Some(at(34))).is_none());
        scroll.after_draw(at(53), at(62));
        scroll.key('k', at(63));
        assert!(scroll.retry(at(65), || Some(at(64))).is_none());
    }

    #[test]
    fn only_stale_animation_passes_yield_until_the_first_keys_deadline() {
        let (root, mut rx) = editor(2);
        let id = WindowId::dummy();
        let mut keys = Keys {
            editor: Some(id),
            ..Default::default()
        };
        let _ = root.ctx.run(Default::default(), |ctx| {
            pacing::begin(ctx);
            pacing::animate(ctx);
        });
        assert!(keys.animation_retry(id, &root, Instant::now()).is_none());
        assert!(keys.key(&root, A, Pressed, false, Some('a')));
        let first = keys.first_sent.unwrap();
        assert!(keys.key(&root, A, Pressed, true, Some('a')));
        let now = first + Duration::from_millis(1);
        let Some(UserEvent::RequestRepaint {
            when, viewport_id, ..
        }) = keys.animation_retry(id, &root, now)
        else {
            panic!("expected bounded retry")
        };
        assert_eq!(viewport_id, egui::ViewportId::ROOT);
        assert_eq!(when, first + Duration::from_millis(4));
        assert!(keys.animation_retry(id, &root, when).is_none());
        assert_eq!(rx.len(), 2);
        assert!(matches!(rx.try_recv(), Ok(Request::Input(_))));
        keys.queued = true;
        assert!(keys.animation_retry(id, &root, now).is_none());
        keys.queued = false;
        root.app.borrow_mut().pending.push_back(Request::Snapshot);
        assert!(keys.animation_retry(id, &root, now).is_none());
        root.app.borrow_mut().pending.clear();
        pacing::begin(&root.ctx);
        assert!(keys.animation_retry(id, &root, now).is_none());
    }

    #[test]
    fn full_channel_preserves_order_and_defers_frame_acknowledgement() {
        let (root, mut rx) = editor(1);
        let mut keys = Keys::default();
        assert!(keys.key(&root, A, Pressed, false, Some('a')));
        assert!(!keys.key(&root, A, Pressed, true, Some('a')));
        assert!(!keys.key(&root, A, Released, false, None));
        root.app.borrow_mut().presented = Some(6);
        root.after_draw();
        assert!(matches!(rx.try_recv(), Ok(Request::Input(_))));
        assert!(matches!(
            root.app.borrow().pending.front(),
            Some(Request::Presented(6))
        ));
        assert!(!root.send('a', false));
        root.app.borrow_mut().pending.clear();
        root.app.borrow_mut().presented = Some(7);
        root.after_draw();
        root.after_draw();
        assert!(matches!(rx.try_recv(), Ok(Request::Presented(7))));
        assert!(rx.is_empty());
    }
}
