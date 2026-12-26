//! What happens to a search through the project when something else comes first.
use std::{future::Future, sync::mpsc::RecvTimeoutError};

use super::*;
use crate::ui::guide::GuideKey;

/// No window and no file has this, so Flare has to look through the project.
const NOWHERE: &str = "no_such_name in no_such_file";

/// Runs a test on a thread of its own. When red hangs, it never waits for anything, so a
/// time limit on the same thread would not end it.
fn without_a_freeze<T: Future<Output = ()>>(test: impl FnOnce() -> T + Send + 'static) {
    let (done, ended) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        // Also sent when the test panics.
        let _done = done;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test());
    });
    let limit = Duration::from_secs(60);
    let ended = ended.recv_timeout(limit);
    assert_ne!(ended, Err(RecvTimeoutError::Timeout), "red hangs");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

impl Harness {
    /// One pass of the editor's loop, which does not wait for the search.
    async fn pass(&mut self) {
        self.editor
            .service_guide(&mut self.screen, &mut self.runtime)
            .await
            .unwrap();
    }

    /// The whole answer comes at once, and its first step has to search.
    async fn answer_and_search(&mut self, text: &str) {
        let turn = self.editor.guide.request.turn;
        let text = text.to_string();
        self.speaker.heard.send(Heard::Text { turn, text }).unwrap();
        self.speaker.heard.send(Heard::Done { turn }).unwrap();
        self.pass().await;
        assert!(self.editor.guide.search.is_some(), "{:#?}", self.rows());
    }

    /// Agrees to the open question. The step after the first one has to search.
    async fn agree_and_search(&mut self) {
        assert!(self.editor.guide.consent.asking.is_some());
        tokio::time::sleep(Duration::from_millis(400)).await;
        self.press(KeyCode::Right, KeyModifiers::NONE).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.key_and_search(KeyCode::Enter).await;
    }

    async fn key_and_search(&mut self, code: KeyCode) {
        let event = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        self.editor
            .process_editor_event(
                event,
                &mut self.screen,
                &mut self.runtime,
                EventRenderMode::Immediate,
            )
            .await
            .unwrap();
        // A digit first waits to see whether a word follows.
        tokio::time::sleep(KEY_OR_WORD).await;
        for _ in 0..3 {
            if self.editor.guide.search.is_none() {
                self.pass().await;
            }
        }
        assert!(self.editor.guide.search.is_some(), "{:#?}", self.rows());
    }

    async fn close(&mut self, window: u64) {
        self.editor
            .focus_target(&FocusTarget::Window(WindowId(window)));
        self.run(Action::CloseWindow).await;
    }

    /// A command that asks first, but does nothing here.
    fn saves_nothing(&mut self) {
        let commands = &mut self.editor.guide.catalog.commands;
        let save = commands.iter_mut().find(|c| c.id == "file.save").unwrap();
        save.action = Action::Refresh;
    }
}

/// A file in a project of its own, where nothing is called `launch` yet.
async fn new_project() -> (Harness, tempfile::TempDir) {
    let project = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(git.success());
    let path = project.path().join("start.rs");
    std::fs::write(&path, "fn start() {}\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.settle().await;
    (h, project)
}

/// The user closed the window that the model named. The edit was meant for that window,
/// so the other one must not get it.
#[test]
fn a_window_that_was_closed_during_the_search_ends_the_answer() {
    without_a_freeze(|| async {
        let (mut h, left, right) = two_files().await;
        let before = h.text(right);
        h.ask("x").await;
        h.answer_and_search(&format!(
            ">do cursor.go_to w{left} | {NOWHERE}\n>do edit.join 2\nDone."
        ))
        .await;
        h.close(left).await;
        h.settle().await;
        assert!(h.shows("not open any more"), "{:#?}", h.rows());
        assert_eq!(h.text(right), before);
        assert!(!h.editor.guide.request.is_running());
    });
}

/// The user wrote the function that Flare was still looking for.
#[test]
fn a_definition_that_was_written_during_the_search_is_found() {
    without_a_freeze(|| async {
        let (mut h, _project) = new_project().await;
        h.ask("x").await;
        h.answer_and_search(">do cursor.go_to | launch\nDone.")
            .await;
        h.run(Action::InsertString("fn launch() {}\n".into())).await;
        h.settle().await;
        assert!(h.shows("launch, line 1 of start.rs"), "{:#?}", h.rows());
        assert!(!h.editor.guide.request.is_running());
    });
}

/// The user agreed to the steps and then closed the window that one of them named.
#[test]
fn a_window_that_was_closed_after_a_yes_ends_the_steps() {
    without_a_freeze(|| async {
        let (mut h, left, right) = two_files().await;
        h.saves_nothing();
        let before = h.text(right);
        h.ask("x").await;
        h.answer(&format!(
            ">do file.save\n>do cursor.go_to w{left} | {NOWHERE}\n>do edit.join 2\nDone."
        ))
        .await;
        h.agree_and_search().await;
        h.close(left).await;
        h.settle().await;
        assert!(h.shows("shows something else now"), "{:#?}", h.rows());
        assert_eq!(h.text(right), before);
        assert!(!h.editor.guide.consent.has_steps());
    });
}

/// The user agreed to the steps and then wrote the function that one of them looks for.
#[test]
fn a_definition_that_was_written_after_a_yes_is_found() {
    without_a_freeze(|| async {
        let (mut h, _project) = new_project().await;
        h.saves_nothing();
        h.ask("x").await;
        h.answer(">do file.save\n>do cursor.go_to | launch\nDone.")
            .await;
        h.agree_and_search().await;
        h.run(Action::InsertString("fn launch() {}\n".into())).await;
        h.settle().await;
        assert!(h.shows("launch, line 1 of start.rs"), "{:#?}", h.rows());
        assert!(!h.editor.guide.consent.has_steps());
    });
}

/// The user chose an offer that has to search, and another one right after it. Only the
/// last choice counts, and it runs once.
#[test]
fn an_offer_replaces_one_that_is_still_searching() {
    without_a_freeze(|| async {
        for searches_too in [false, true] {
            let (mut h, project) = new_project().await;
            for name in ["one.rs", "two.rs", "three.rs"] {
                std::fs::write(project.path().join(name), "fn launch() {}\n").unwrap();
            }
            h.ask("x").await;
            h.answer(">offer window.split_vertical | Split it\n>do cursor.go_to | launch\nHere.")
                .await;
            assert!(h.shows("1 Split it"), "{:#?}", h.rows());
            let file = |h: &Harness| h.editor.guide_sight().windows[0].name.clone();
            let (before, windows) = (file(&h), h.geometry().len());

            h.key_and_search(KeyCode::Char('2')).await;
            // Before the search can end, however fast it is.
            let choice = if searches_too { 2 } else { 0 };
            h.editor
                .guide
                .keys
                .wishes
                .push_back(GuideKey::Offer(choice));
            h.settle().await;
            if searches_too {
                let chosen = format!("3 launch in {}", file(&h));
                assert!(h.shows(&chosen), "{chosen}: {:#?}", h.rows());
                assert_eq!(h.geometry().len(), windows);
            } else {
                assert_eq!(file(&h), before, "{:#?}", h.rows());
                assert_eq!(h.geometry().len(), windows + 1);
            }
        }
    });
}

/// The user pressed Escape or asked something else, while Flare was still searching or
/// when it had just finished.
#[test]
fn escape_and_a_new_question_end_a_search() {
    without_a_freeze(|| async {
        for finished in [false, true] {
            for asks in [false, true] {
                let mut h = Harness::new();
                let wrap = h.editor.window().wrap;
                h.ask("x").await;
                if asks {
                    h.chars("y").await;
                }
                h.answer_and_search(&format!(
                    ">do cursor.go_to | {NOWHERE}\n>do view.toggle_wrap\nDone."
                ))
                .await;
                while finished && h.editor.look_for_search_result().await {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                if asks {
                    h.press(KeyCode::Enter, KeyModifiers::NONE).await;
                } else {
                    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
                    assert!(h.editor.guide.search.is_none());
                    h.ask("y").await;
                }
                // The next request starts from nothing, and the old steps never run.
                assert_eq!(h.editor.window().wrap, wrap);
                h.answer(">do view.toggle_wrap\nDone.").await;
                assert_eq!(h.editor.window().wrap, !wrap);
                assert!(!h.shows("no_such_name"), "{:#?}", h.rows());
                assert!(!h.editor.guide.request.is_running());
            }
        }
    });
}
