//! The editor never touches the window. Coalesce presentation by row, never by input.
use eframe::egui;
use red::{
    cli::Args,
    editor::{native::blood::Bleeding, Action, DetachedEditorCore},
    headless::{InputEvent, LinePatch, RenderDelta},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

pub struct Launch {
    pub args: Args,
    pub config: Box<red::config::LoadedConfig>,
    pub source: crate::settings::Source,
    pub remember_workspace: bool,
}

pub enum Exit {
    Quit,
    Restart,
    Chooser,
}

pub enum Request {
    CloseProject,
    UpdateHint(bool),
    /// Whether the window would paint blood now.
    ShowsBlood(bool),
    Restart,
    Input(InputEvent),
    Resize(u16, u16),
    Focus(bool),
    Action(Box<Action>),
    Presented(u64),
    Snapshot,
}
impl From<Action> for Request {
    fn from(action: Action) -> Self {
        Self::Action(Box::new(action))
    }
}
impl From<InputEvent> for Request {
    fn from(event: InputEvent) -> Self {
        Self::Input(event)
    }
}

/// What bled since the window took its last frame. A hidden window takes none.
#[derive(Default)]
pub struct Wounds(Vec<(Instant, Bleeding)>);
impl Wounds {
    /// Older moments are no news when the window comes back.
    const FRESH: Duration = Duration::from_secs(1);
    const MOST: usize = 16;

    fn add(&mut self, events: Vec<Bleeding>, now: Instant) {
        for event in events {
            if matches!(event, Bleeding::Moment { .. }) {
                self.forget_old(now);
                if self.0.len() >= Self::MOST {
                    continue;
                }
            } else {
                // The whole page changes, whatever happened on it before.
                self.0.clear();
            }
            self.0.push((now, event));
        }
    }

    /// The theme has changed for good, so a spill or a drain never gets too old.
    fn forget_old(&mut self, now: Instant) {
        self.0.retain(|(at, event)| {
            !matches!(event, Bleeding::Moment { .. }) || now.duration_since(*at) < Self::FRESH
        });
    }

    pub fn take(&mut self, now: Instant) -> Vec<Bleeding> {
        self.forget_old(now);
        std::mem::take(&mut self.0)
            .into_iter()
            .map(|(_, event)| event)
            .collect()
    }
}

#[derive(Default)]
pub struct Frame {
    pub check_updates: bool,
    pub update_position: Option<(usize, usize)>,
    pub restart_blocked: bool,
    pub scene: Option<red::editor::native::Presentation>,
    pub bleeding: Wounds,
    pub settings: Option<anyhow::Result<crate::settings::Settings>>,
    pub lines: BTreeMap<usize, LinePatch>,
    pub revision: Option<u64>,
    published: Option<Instant>,
    pub base_revision: Option<u64>,
    pub error: Option<String>,
    // Return the original request only if Red failed before an editor existed.
    pub failed_open: Option<Box<Args>>,
    pub exit: Option<Exit>,
}
impl Frame {
    // The UI atomically takes all pending rows. Only the first unread
    // revision needs to wake the renderer.
    fn merge(&mut self, delta: RenderDelta, base: Option<u64>) -> bool {
        let wake = self.revision.is_none();
        // Unconsumed patches still depend on the revision visible when the
        // first row was published. A full frame supersedes every older patch.
        if wake {
            self.base_revision = base;
        }
        if base.is_none() {
            self.base_revision = None;
            self.lines.clear();
        }
        for line in delta.lines {
            self.lines.insert(line.row, line);
        }
        self.revision = Some(delta.revision);
        self.published = Some(Instant::now());
        wake
    }
}

pub struct Bridge {
    pub tx: mpsc::Sender<Request>,
    frame: Arc<Mutex<Frame>>,
}
impl Bridge {
    #[cfg(test)]
    pub fn test_channel(capacity: usize) -> (Self, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(capacity);
        (
            Self {
                tx,
                frame: Default::default(),
            },
            rx,
        )
    }

    /// A frame published before dispatch cannot contain this key. Give Red
    /// a chance to merge its result, even if an earlier frame is unread.
    /// A busy writer or any non-frame notification takes priority.
    pub fn can_yield_animation(&self, sent: Instant) -> bool {
        self.frame.try_lock().is_ok_and(|frame| {
            frame.published.is_none_or(|at| at < sent)
                && frame.settings.is_none()
                && frame.error.is_none()
                && frame.exit.is_none()
                && !frame.check_updates
                && !frame.restart_blocked
        })
    }

    pub fn take(&self) -> Frame {
        std::mem::take(&mut *self.frame.lock().unwrap())
    }
    pub fn start(launch: Launch, ctx: egui::Context, size: (u16, u16)) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel(512);
        let frame = Arc::new(Mutex::new(Frame::default()));
        let output = frame.clone();
        std::thread::Builder::new()
            .name("red-editor".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let mut failed_open = None;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> anyhow::Result<Exit> {
                        let rt = tokio::runtime::Builder::new_multi_thread()
                            .enable_all()
                            .thread_stack_size(8 * 1024 * 1024)
                            .build()?;
                        rt.block_on(tokio::task::LocalSet::new().run_until(run(
                            launch,
                            size,
                            rx,
                            &output,
                            &ctx,
                            &mut failed_open,
                        )))
                    },
                ));
                let mut end = output.lock().unwrap();
                end.failed_open = failed_open;
                match result {
                    Ok(Ok(exit)) => end.exit = Some(exit),
                    Ok(Err(error)) => end.error = Some(format!("{error:#}")),
                    Err(_) => {
                        end.error = Some("Editor thread panicked. Check the Revide log.".into())
                    }
                }
                drop(end);
                ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
            })?;
        Ok(Self { tx, frame })
    }
}

// Never wait for a burst to form. Look ahead by one request, leaving
// non-text input in order and limiting the time between UI notifications.
#[derive(Default)]
struct KeyBurst {
    next: Option<Request>,
    started: Option<Instant>,
}

fn plain_key(request: Option<&Request>) -> bool {
    matches!(request, Some(Request::Input(InputEvent::Key {
        code: red::headless::KeyCode::Character(_), modifiers, ..
    })) if modifiers.is_empty())
}

impl KeyBurst {
    fn continues(&mut self, rx: &mut mpsc::Receiver<Request>, now: Instant) -> bool {
        let start = *self.started.get_or_insert(now);
        if now.duration_since(start) < Duration::from_millis(8) {
            self.next = rx.try_recv().ok();
            if plain_key(self.next.as_ref()) {
                return true;
            }
        }
        self.started = None;
        false
    }
}

fn wake_editor(ctx: &egui::Context) {
    // In egui 0.32 a zero delay requests two passes. A positive delay
    // below the predicted frame time wakes immediately for just one.
    ctx.request_repaint_after_for(Duration::from_micros(1), egui::ViewportId::ROOT);
}

async fn run(
    launch: Launch,
    size: (u16, u16),
    mut rx: mpsc::Receiver<Request>,
    output: &Mutex<Frame>,
    ctx: &egui::Context,
    failed_open: &mut Option<Box<Args>>,
) -> anyhow::Result<Exit> {
    let Launch {
        args,
        config,
        mut source,
        remember_workspace,
    } = launch;
    let editor = red::startup::prepare_configured_editor(
        &args,
        Some((size.0.into(), size.1.into())),
        *config,
    )
    .await
    .inspect_err(|_| *failed_open = Some(Box::new(args)))?;
    let mut reload = tokio::time::interval(Duration::from_millis(400));
    reload.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut core = DetachedEditorCore::embedded(editor).await?;
    let mut interval = tokio::time::interval(Duration::from_millis(10));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_revision: Option<u64> = None;
    let mut wake_pending = false;
    let mut publish = |core: &mut DetachedEditorCore, delta: Option<RenderDelta>, defer: bool| {
        let (frame, base) = match (delta, last_revision) {
            (Some(d), Some(rev)) if (rev..=rev.saturating_add(1)).contains(&d.revision) => {
                (d, Some(rev))
            }
            _ => (core.snapshot(None), None),
        };
        last_revision = Some(frame.revision);
        let scene = core.presentation();
        let bleeding = core.take_bleeding();
        let mut pending = output.lock().unwrap();
        pending.update_position = core.update_position();
        // Keep every revision available to an animation already in progress.
        // Only defer the new wake, never editor processing or row merging.
        wake_pending |= pending.merge(frame, base);
        pending.scene = Some(scene);
        pending.bleeding.add(bleeding, Instant::now());
        drop(pending);
        if !defer && std::mem::take(&mut wake_pending) {
            wake_editor(ctx);
        }
    };
    let result = async {
        core.prepare_startup_welcome()?;
        let mut release = core.prepare_startup_whats_new()?;
        publish(&mut core, None, false);
        let recorded = remember_workspace
            .then(crate::launcher::Recents::record)
            .flatten();
        let mut close_project = false;
        let mut restart = false;
        let mut burst = KeyBurst::default();
        while !core.stopped() {
            // Forget rejected closes and cancelled writes before accepting another quit.
            close_project &= core.quit_pending();
            restart &= core.quit_pending();
            if core.take_update_check() {
                output.lock().unwrap().check_updates = true;
                ctx.request_repaint();
            }
            let request = if let Some(next) = burst.next.take() {
                Some(next)
            } else {
                tokio::select! {
                    _ = reload.tick() => {
                        if let Some(settings) = source.reload() {
                            output.lock().unwrap().settings = Some(settings);
                            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
                        }
                        continue;
                    }
                    _ = interval.tick() => {
                        if let Some(delta) = core.tick().await? {
                            publish(&mut core, Some(delta), false);
                        }
                        continue;
                    }
                    request = rx.recv() => request,
                }
            };
            let key = plain_key(request.as_ref());
            let delta = match request {
                None => {
                    core.persist();
                    break;
                }
                Some(Request::Input(event)) => core.input(event).await?,
                Some(Request::Focus(focused)) => core.focus(focused).await?,
                Some(Request::Resize(w, h)) => {
                    core.resize(w, h).await?;
                    publish(&mut core, None, false);
                    continue;
                }
                Some(Request::Snapshot) => {
                    publish(&mut core, None, false);
                    continue;
                }
                Some(Request::ShowsBlood(shows)) => {
                    core.set_shows_blood(shows);
                    continue;
                }
                Some(Request::UpdateHint(show)) => core.reserve_update_hint(show)?,
                Some(Request::Restart) => {
                    if !core.can_restart_for_update() {
                        output.lock().unwrap().restart_blocked = true;
                        ctx.request_repaint();
                        continue;
                    }
                    close_project = false;
                    restart = true;
                    core.window_action(Action::Quit(false)).await?
                }
                Some(Request::CloseProject) => {
                    restart = false;
                    close_project = true;
                    core.window_action(Action::Quit(false)).await?
                }
                Some(Request::Action(action)) => {
                    if matches!(*action, Action::Quit(_)) {
                        close_project = false;
                        restart = false;
                    }
                    core.window_action(*action).await?
                }
                Some(Request::Presented(rev)) => {
                    core.mark_frame_presented(rev);
                    if release {
                        core.mark_whats_new_presented();
                        release = false;
                    }
                    continue;
                }
            };
            if !core.stopped() {
                let defer = key && burst.continues(&mut rx, Instant::now());
                publish(&mut core, Some(delta), defer);
            }
        }
        if close_project && core.stopped() {
            if let Some(folder) = recorded {
                if let Err(e) = crate::launcher::Recents::close(&folder) {
                    eprintln!("Could not clear last workspace: {e:#}");
                }
            }
            return Ok(Exit::Chooser);
        }
        Ok(if restart && core.stopped() {
            Exit::Restart
        } else {
            Exit::Quit
        })
    }
    .await;
    if result.is_err() {
        core.persist();
    }
    core.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use red::headless::{KeyCode, KeyKind};
    fn press(code: KeyCode) -> InputEvent {
        InputEvent::Key {
            code,
            modifiers: vec![],
            key_kind: KeyKind::Press,
        }
    }
    fn drive(dir: &std::path::Path, test: &str, stage: &str) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", dir)
            .env("REVIDE_TEST_CHILD", stage)
            .env("RUST_MIN_STACK", "33554432")
            .args(["--exact", test, "--nocapture"])
            .stdin(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "failed at {stage}");
    }

    fn session(folder: &std::path::Path, requests: Vec<Request>) -> Exit {
        session_into(folder, "file.txt", requests, &Mutex::default())
    }

    fn session_into(
        folder: &std::path::Path,
        file: &str,
        requests: Vec<Request>,
        frame: &Mutex<Frame>,
    ) -> Exit {
        use crate::settings::Source;
        let source = Source::new(Default::default());
        let launch = Launch {
            args: Args::parse_from(["revide", "-r", folder.to_str().unwrap(), file]),
            config: Box::new(source.load().unwrap()),
            source,
            remember_workspace: true,
        };
        let (tx, rx) = mpsc::channel(requests.len());
        for request in requests {
            tx.try_send(request).unwrap();
        }
        drop(tx);
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(run(
                launch,
                (80, 24),
                rx,
                frame,
                &egui::Context::default(),
                &mut None,
            )))
            .unwrap()
    }

    #[test]
    fn a_hidden_window_does_not_save_up_old_blood() {
        use red::editor::native::blood::Moment;
        let saved = |row| Bleeding::Moment {
            moment: Moment::Saved(0, row),
            pane: (0, 0, 10, 10),
        };
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs_f64(seconds);
        let mut wounds = Wounds::default();

        // An agent saves ten times a second while the window is hidden.
        for save in 0..600 {
            wounds.add(vec![saved(save)], after(save as f64 / 10.));
            assert!(wounds.0.len() <= Wounds::MOST);
        }
        assert_eq!(wounds.take(after(59.95)).last(), Some(&saved(599)));
        wounds.add(vec![saved(1)], after(60.));
        assert!(wounds.take(after(62.)).is_empty());

        // Many at once.
        wounds.add((0..100).map(saved).collect(), after(70.));
        assert_eq!(wounds.take(after(70.)).len(), Wounds::MOST);
        assert!(wounds.take(after(70.)).is_empty());

        // The theme did change, so only its last change has to be shown.
        let (spill, drain) = (Bleeding::Spill((1, 1)), Bleeding::Drain((2, 2)));
        wounds.add(vec![saved(1), spill, saved(2), drain.clone()], after(80.));
        wounds.add(vec![saved(3)], after(80.5));
        assert_eq!(wounds.take(after(200.)), [drain]);
    }

    #[test]
    fn the_window_gets_everything_that_bled_between_two_frames() {
        use red::editor::native::blood::Moment;
        let test = "bridge::tests::the_window_gets_everything_that_bled_between_two_frames";
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            drive(dir.path(), test, "blood");
            return;
        }
        let folder = std::env::current_dir().unwrap();
        std::fs::create_dir_all(folder.join("red")).unwrap();
        std::fs::write(
            folder.join("red/config.toml"),
            "show_whats_new=false\ndisable_ai=true\n[lsp]\nenabled=false",
        )
        .unwrap();
        std::fs::write(folder.join("file.txt"), "one\ntwo\n").unwrap();
        let requests = ":blood\rdd:q!\r"
            .chars()
            .map(|key| match key {
                '\r' => KeyCode::Enter,
                key => KeyCode::Character(key),
            })
            .map(|code| Request::Input(press(code)))
            .collect();
        // Nobody takes a frame in between, like a window that is slow to draw.
        let frame = Mutex::default();
        assert!(matches!(
            session_into(&folder, "file.txt", requests, &frame),
            Exit::Quit
        ));
        let bled = frame.into_inner().unwrap().bleeding.take(Instant::now());
        let [Bleeding::Spill(_), Bleeding::Moment { moment, .. }] = bled.as_slice() else {
            panic!("{bled:?}");
        };
        let Moment::Cut(letters) = moment else {
            panic!("{moment:?}");
        };
        let text: String = letters.iter().map(|letter| letter.2.as_str()).collect();
        assert_eq!(text, "one");
    }

    #[test]
    fn a_window_bleeds_for_the_first_blood_file_once_it_can() {
        let test = "bridge::tests::a_window_bleeds_for_the_first_blood_file_once_it_can";
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            drive(dir.path(), test, "first");
            return;
        }
        let folder = std::env::current_dir().unwrap();
        std::fs::create_dir_all(folder.join("red")).unwrap();
        std::fs::write(
            folder.join("red/config.toml"),
            "show_whats_new=false\ndisable_ai=true\n[lsp]\nenabled=false",
        )
        .unwrap();
        std::fs::write(folder.join("heart.blood"), "fn main() {}\n").unwrap();
        // Three windows, one after the other. The first one has motion turned off.
        for (shows, bleeds) in [(false, false), (true, true), (true, false)] {
            let keys = "l:q!\r".chars().map(|key| match key {
                '\r' => KeyCode::Enter,
                key => KeyCode::Character(key),
            });
            let requests = std::iter::once(Request::ShowsBlood(shows))
                .chain(keys.map(|code| Request::Input(press(code))))
                .collect();
            let frame = Mutex::default();
            session_into(&folder, "heart.blood", requests, &frame);
            let bled = frame.into_inner().unwrap().bleeding.take(Instant::now());
            assert_eq!(matches!(bled.as_slice(), [Bleeding::Visit(_)]), bleeds);
            assert_eq!(bled.is_empty(), !bleeds);
        }
    }

    #[test]
    fn burst_preserves_text_undo_and_command_boundaries() {
        let test = "bridge::tests::burst_preserves_text_undo_and_command_boundaries";
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            drive(dir.path(), test, "burst");
            return;
        }
        let folder = std::env::current_dir().unwrap();
        // An empty profile routes the first keys to the welcome tutorial.
        std::fs::create_dir_all(folder.join("red")).unwrap();
        std::fs::write(
            folder.join("red/config.toml"),
            "show_whats_new=false\ndisable_ai=true\n[lsp]\nenabled=false",
        )
        .unwrap();
        std::fs::write(folder.join("file.txt"), "original\n").unwrap();
        let text = |s: &'static str| {
            s.chars()
                .map(|ch| Request::Input(press(KeyCode::Character(ch))))
        };
        let requests = text("idiscard this")
            .chain([press(KeyCode::Escape).into(), Action::Undo.into()])
            .chain(text("iOlá 東京 "))
            .chain([press(KeyCode::Escape).into()])
            .chain(text(":wq"))
            .chain([press(KeyCode::Enter).into()])
            .collect();
        assert!(matches!(session(&folder, requests), Exit::Quit));
        assert_eq!(
            std::fs::read_to_string(folder.join("file.txt")).unwrap(),
            "Olá 東京 original\n"
        );
    }

    #[test]
    fn close_project_only_returns_to_chooser_after_safe_shutdown() {
        use crate::launcher::{startup, Recents, Startup};
        let test = "bridge::tests::close_project_only_returns_to_chooser_after_safe_shutdown";
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            drive(dir.path(), test, "switch");
            return;
        }
        let base = std::env::current_dir().unwrap().canonicalize().unwrap();
        let first = base.join("first");
        let second = base.join("second");
        for folder in [&first, &second] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("file.txt"), "hello").unwrap();
        }
        let blank = Args::parse_from(["revide"]);
        assert!(matches!(startup(&blank, false, true), Startup::Choose));
        let rejected = session(
            &first,
            vec![
                press(KeyCode::Character('i')).into(),
                press(KeyCode::Character('x')).into(),
                press(KeyCode::Escape).into(),
                Request::Restart,
                Request::CloseProject,
                Action::Undo.into(),
                Action::Quit(false).into(),
            ],
        );
        assert!(matches!(rejected, Exit::Quit));
        assert!(
            matches!(startup(&blank, false, true), Startup::Restore(root) if root == first.to_str().unwrap())
        );
        assert!(matches!(startup(&blank, true, true), Startup::Choose));
        assert!(matches!(startup(&blank, false, false), Startup::Choose));
        assert!(matches!(
            session(&first, vec![Request::CloseProject]),
            Exit::Chooser
        ));
        assert!(matches!(startup(&blank, false, true), Startup::Choose));
        assert_eq!(Recents::load().unwrap().folders[0], first);
        assert!(matches!(
            session(&second, vec![Action::Quit(false).into()]),
            Exit::Quit
        ));
        assert!(
            matches!(startup(&blank, false, true), Startup::Restore(root) if root == second.to_str().unwrap())
        );
        assert!(matches!(
            session(&second, vec![Request::UpdateHint(true), Request::Restart]),
            Exit::Restart
        ));
        Recents::remove(&second).unwrap();
        assert!(matches!(startup(&blank, false, true), Startup::Choose));
    }

    #[test]
    fn recovery_after_exit_keeps_edits_and_external_changes_separate() {
        let Ok(stage) = std::env::var("REVIDE_TEST_CHILD") else {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("work file.txt");
            std::fs::write(&path, "hello world\n").unwrap();
            let test =
                "bridge::tests::recovery_after_exit_keeps_edits_and_external_changes_separate";
            drive(dir.path(), test, "before");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello world\n");
            std::fs::write(&path, "external change\n").unwrap();
            drive(dir.path(), test, "after");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "external change\n");
            return;
        };
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let file = if stage == "before" {
                    "work file.txt"
                } else {
                    "--resume"
                };
                let args = Args::parse_from([
                    "revide",
                    "-c",
                    "disable_ai=true",
                    "-c",
                    "clipboard.enabled=false",
                    "-c",
                    "lsp.enabled=false",
                    file,
                ]);
                let editor = red::startup::prepare_editor(&args, Some((100, 30)))
                    .await
                    .unwrap();
                let mut core = DetachedEditorCore::embedded(editor).await.unwrap();
                if stage == "before" {
                    let initial = core.presentation().caret.unwrap();
                    assert_eq!(initial.text, "h");
                    assert!(initial.navigation.is_some());
                    let moved = core.input(press(KeyCode::Character('l'))).await.unwrap();
                    // The breadcrumb plugin may install its row during this event.
                    let next = core.presentation().caret.unwrap();
                    assert_eq!(next.text, "e");
                    assert_eq!(next.position.0, initial.position.0 + 1);
                    assert_eq!(moved.cursor_state.unwrap().position, Some(next.position));
                    let full = core.snapshot(None);
                    let row = &full.lines[next.position.1];
                    assert!(row.text.contains("hello world"));
                    assert!(row
                        .spans
                        .iter()
                        .any(|s| s.text.contains("hello world") && s.style.bg != next.style.bg));
                    core.input(press(KeyCode::Character('0'))).await.unwrap();
                    core.input(press(KeyCode::Character('i'))).await.unwrap();
                    core.input(InputEvent::Paste {
                        text: "é東京 ".into(),
                    })
                    .await
                    .unwrap();
                    core.input(press(KeyCode::Escape)).await.unwrap();
                    core.persist();
                    // Simulate losing the process after a completed checkpoint.
                    std::process::exit(0);
                }
                let frame = core.snapshot(None);
                assert!(
                    frame
                        .lines
                        .iter()
                        .any(|line| line.text.contains("é東京 hello world")),
                    "{:?}",
                    frame
                        .lines
                        .iter()
                        .map(|l| l.text.trim_end())
                        .collect::<Vec<_>>()
                );
                assert!(core.presentation().title.contains('●'));
                core.window_action(Action::Quit(false)).await.unwrap();
                assert!(!core.stopped());
                core.shutdown().await;
            }));
    }

    #[test]
    fn bursts_stop_at_an_empty_queue_non_text_requests_and_frame_budget() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut burst = KeyBurst::default();
        let now = Instant::now();
        assert!(!burst.continues(&mut rx, now));
        let enqueue = |ch| tx.try_send(press(KeyCode::Character(ch)).into()).unwrap();
        enqueue('a');
        tx.try_send(Request::Focus(false)).unwrap();
        enqueue('b');
        enqueue('c');
        assert!(burst.continues(&mut rx, now));
        assert!(matches!(
            burst.next.take(),
            Some(Request::Input(InputEvent::Key {
                code: KeyCode::Character('a'),
                ..
            }))
        ));
        assert!(!burst.continues(&mut rx, now));
        assert!(matches!(burst.next.take(), Some(Request::Focus(false))));
        assert!(burst.continues(&mut rx, now));
        assert!(matches!(
            burst.next.take(),
            Some(Request::Input(InputEvent::Key {
                code: KeyCode::Character('b'),
                ..
            }))
        ));
        assert!(!burst.continues(&mut rx, now + Duration::from_millis(8)));
        assert!(burst.next.is_none());
        assert!(matches!(
            rx.try_recv(),
            Ok(Request::Input(InputEvent::Key {
                code: KeyCode::Character('c'),
                ..
            }))
        ));
        assert!(!plain_key(Some(&Request::Input(press(KeyCode::Escape)))));
    }

    #[test]
    fn animation_can_wait_for_a_key_newer_than_the_pending_frame() {
        let sent = Instant::now();
        let (bridge, _rx) = Bridge::test_channel(1);
        assert!(bridge.can_yield_animation(sent));
        let mut writing = bridge.frame.lock().unwrap();
        assert!(!bridge.can_yield_animation(sent));
        let delta = |revision| RenderDelta {
            revision,
            lines: vec![],
            cursor: (0, 0),
            cursor_state: None,
        };
        assert!(writing.merge(delta(5), Some(4)));
        let published = writing.published.unwrap();
        drop(writing);
        assert!(!bridge.can_yield_animation(sent));
        assert!(!bridge.can_yield_animation(published));
        assert!(bridge.can_yield_animation(published + Duration::from_millis(1)));
        // No second notification is necessary. The retry still sees the
        // newest result and the original base for the unconsumed rows.
        let next = Instant::now();
        assert!(!bridge.frame.lock().unwrap().merge(delta(6), Some(5)));
        assert!(!bridge.can_yield_animation(next));
        let frame = bridge.take();
        assert_eq!(frame.revision, Some(6));
        assert_eq!(frame.base_revision, Some(4));
        bridge.frame.lock().unwrap().check_updates = true;
        assert!(!bridge.can_yield_animation(sent));
        assert!(bridge.take().check_updates);
        assert!(bridge.can_yield_animation(sent));
    }

    #[test]
    fn pending_rows_keep_the_oldest_base_and_newest_contents() {
        let delta = |row, revision| RenderDelta {
            revision,
            lines: vec![LinePatch {
                row,
                text: revision.to_string(),
                spans: vec![],
            }],
            cursor: (0, 0),
            cursor_state: None,
        };
        let mut frame = Frame::default();
        assert!(frame.merge(delta(0, 12), Some(11)));
        assert!(!frame.merge(delta(1, 13), Some(12)));
        assert!(!frame.merge(delta(0, 14), Some(13)));
        assert_eq!(frame.base_revision, Some(11));
        assert_eq!(frame.lines[&0].text, "14");
        assert_eq!(frame.lines[&1].text, "13");
        assert!(!frame.merge(delta(2, 20), None));
        assert_eq!(frame.base_revision, None);
        assert_eq!(frame.lines.len(), 1);
        assert_eq!(frame.revision, Some(20));
        let _consumed = std::mem::take(&mut frame);
        assert!(frame.merge(delta(3, 21), Some(20)));
    }

    #[test]
    fn extensionless_config_uses_the_detected_colors_in_native_frames() {
        use red::color::Color;
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("ghostty")).unwrap();
            let file = dir.path().join("ghostty/config");
            let text =
                "# Look and feel\nfont-family = \"Maple Mono\"\nwindow-padding-color = extend\n";
            std::fs::write(&file, text).unwrap();
            drive(
                dir.path(),
                "bridge::tests::extensionless_config_uses_the_detected_colors_in_native_frames",
                "conf",
            );
            assert_eq!(std::fs::read_to_string(file).unwrap(), text);
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let args = Args::parse_from([
                    "revide",
                    "-c",
                    "theme=red-light.json",
                    "-c",
                    "clipboard.enabled=false",
                    "-c",
                    "lsp.enabled=false",
                    "-c",
                    "disable_ai=true",
                    "ghostty/config",
                ]);
                let editor = red::startup::prepare_editor(&args, Some((112, 24)))
                    .await
                    .unwrap();
                let mut core = DetachedEditorCore::embedded(editor).await.unwrap();
                for mode in [None, Some("off"), Some("auto")] {
                    if let Some(choice) = mode {
                        core.window_action(Action::SetSyntax(choice.into()))
                            .await
                            .unwrap();
                    }
                    let mut frame = Frame::default();
                    frame.merge(core.snapshot(None), None);
                    let color = |token: &str| {
                        frame
                            .lines
                            .values()
                            .flat_map(|line| &line.spans)
                            .find(|span| span.text.contains(token))
                            .unwrap_or_else(|| panic!("missing {token}"))
                            .style
                            .fg
                    };
                    let plain = color("extend");
                    if mode == Some("off") {
                        assert_eq!(color("Look and feel"), plain);
                        assert_eq!(color("Maple Mono"), plain);
                    } else {
                        assert!(frame.lines.values().any(
                            |line| line.text.contains("NORMAL") && line.text.contains(" conf ")
                        ));
                        assert_eq!(
                            color("Look and feel"),
                            Some(Color::Rgb {
                                r: 133,
                                g: 130,
                                b: 140
                            })
                        );
                        assert_eq!(
                            color("Maple Mono"),
                            Some(Color::Rgb {
                                r: 134,
                                g: 96,
                                b: 60
                            })
                        );
                        assert_eq!(
                            plain,
                            Some(Color::Rgb {
                                r: 43,
                                g: 42,
                                b: 48
                            })
                        );
                    }
                }
                core.shutdown().await;
            }));
    }

    #[test]
    fn editor_without_terminal() {
        // A subprocess isolates config, workspace and the process-wide logger.
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            drive(dir.path(), "bridge::tests::editor_without_terminal", "edit");
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let args = Args::parse_from([
                    "revide",
                    "example.txt",
                    "-c",
                    "clipboard.enabled=false",
                    "-c",
                    "lsp.enabled=false",
                    "-c",
                    "disable_ai=true",
                ]);
                let editor = red::startup::prepare_editor(&args, Some((80, 24)))
                    .await
                    .unwrap();
                let mut core = DetachedEditorCore::embedded(editor).await.unwrap();
                let mut frame = Frame::default();
                frame.merge(core.snapshot(None), None);
                for c in "ihello".chars() {
                    frame.merge(
                        core.input(press(KeyCode::Character(c))).await.unwrap(),
                        frame.revision,
                    );
                }
                frame.merge(
                    core.input(press(KeyCode::Escape)).await.unwrap(),
                    frame.revision,
                );
                assert!(frame.lines.values().any(|l| l.text.contains("hello")));
                core.window_action(Action::Quit(false)).await.unwrap();
                assert!(!core.stopped());
                core.window_action(Action::Undo).await.unwrap();
                assert!(!core
                    .snapshot(None)
                    .lines
                    .iter()
                    .any(|l| l.text.contains("hello")));
                core.window_action(Action::Redo).await.unwrap();
                core.resize(240, 80).await.unwrap();
                assert_eq!(core.snapshot(None).lines.len(), 80);
                for c in ":wq".chars() {
                    core.input(press(KeyCode::Character(c))).await.unwrap();
                }
                core.input(press(KeyCode::Enter)).await.unwrap();
                assert!(core.stopped());
                core.shutdown().await;
                assert_eq!(
                    std::fs::read_to_string("example.txt").unwrap().trim_end(),
                    "hello"
                );
            }));
    }

    #[test]
    fn file_jumps_paint_the_trail_in_both_directions() {
        if std::env::var_os("REVIDE_TEST_CHILD").is_none() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("jump.rs"), "#[cfg(unix)]\n".repeat(150)).unwrap();
            drive(
                dir.path(),
                "bridge::tests::file_jumps_paint_the_trail_in_both_directions",
                "jump",
            );
            return;
        }
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(check_jump_trails()));
    }

    async fn check_jump_trails() {
        use crate::{
            cursor::Cursor,
            effects::{CursorSettings, Effect},
            grid::Grid,
        };
        use egui::{vec2, Context, LayerId, Pos2, RawInput, Rect, Shape};
        use red::headless::KeyCode::{Character, Escape};
        let args = Args::parse_from([
            "revide",
            "-c",
            "disable_ai=true",
            "-c",
            "clipboard.enabled=false",
            "-c",
            "lsp.enabled=false",
            "jump.rs",
        ]);
        let editor = red::startup::prepare_editor(&args, Some((100, 30)))
            .await
            .unwrap();
        let mut core = DetachedEditorCore::embedded(editor).await.unwrap();
        let mut cursor = Cursor::new(CursorSettings {
            vfx_mode: vec![Effect::Railgun],
            ..Default::default()
        });
        let ctx = Context::default();
        let mut last_row = 0;
        // Draw a settled frame for every key. Coalescing the two g presses
        // would hide the intermediate waiting cursor and miss the regression.
        for (time, (key, direction)) in [
            (None, 0),
            (Some(Character('G')), 1),
            (Some(Character('g')), 0),
            (Some(Character('g')), -1),
            (Some(Character('g')), 0),
            (Some(Escape), 0),
            (Some(Character('1')), 0),
            (Some(Character('0')), 0),
            (Some(Character('G')), 1),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(code) = key {
                core.input(press(code)).await.unwrap();
            }
            let caret = core.presentation().caret.unwrap();
            let row = caret.position.1 as isize;
            if time > 0 {
                assert_eq!((row - last_row).signum(), direction, "key {time}");
            }
            last_row = row;
            ctx.begin_pass(RawInput {
                time: Some(time as f64),
                focused: true,
                ..Default::default()
            });
            let grid = Grid::new(
                &ctx,
                Rect::from_min_size(Pos2::ZERO, vec2(1200., 900.)),
                16.,
            );
            cursor.paint(
                &ctx.layer_painter(LayerId::background()),
                &grid,
                Some(&caret),
                "",
                None,
                true,
            );
            let shapes = ctx.end_pass().shapes;
            let particles = shapes.iter().any(|s| matches!(s.shape, Shape::Circle(_)));
            let trail = shapes.iter().any(|s| matches!(s.shape, Shape::Path(_)));
            assert_eq!(particles, direction != 0, "railgun after key {time}");
            assert_eq!(trail, direction != 0, "stretch after key {time}");
        }
        core.shutdown().await;
    }
}

#[test]
fn editor_wake_schedules_one_pass() {
    let ctx = egui::Context::default();
    let pass = || {
        let _ = ctx.run(Default::default(), |_| {});
    };
    for _ in 0..3 {
        pass();
    }
    assert!(!ctx.has_requested_repaint());
    wake_editor(&ctx);
    assert!(ctx.has_requested_repaint());
    pass();
    assert!(!ctx.has_requested_repaint());
}
