//! Someone's first `.blood` file. Every test remembers it in a folder of its own.
use super::*;
use crate::{
    action::Action, config::KeyAction, editor::EventRenderMode, plugin::Runtime,
    preferences::PreferencesStore,
};
use crossterm::event::{Event, KeyCode, KeyEvent};
use std::path::Path;

/// An editor that shows no `.blood` file yet. `F2` opens `heart.blood`.
fn editor_in(dir: &Path) -> (Editor, RenderBuffer) {
    let mut editor = editor();
    editor.preferences = PreferencesStore::load(dir.join("state/preferences.json"));
    editor.stdout = std::io::BufWriter::new(Box::new(std::io::sink()));
    editor.terminal_output_enabled = true;
    let file = dir.join("heart.blood");
    std::fs::write(&file, PAGE_OF_CODE).unwrap();
    let open = Action::OpenFile(file.display().to_string());
    let keys = &mut editor.config.keys.normal;
    keys.insert("F2".into(), KeyAction::Single(open));
    keys.insert("x".into(), KeyAction::Single(Action::DeleteCharAtCursorPos));
    let mut buffer = RenderBuffer::new(60, 20, &Style::default());
    editor.render(&mut buffer).unwrap();
    (editor, buffer)
}

async fn press(editor: &mut Editor, buffer: &mut RenderBuffer, key: KeyCode) {
    let event = Event::Key(KeyEvent::from(key));
    let mut runtime = Runtime::new();
    editor
        .process_editor_event(event, buffer, &mut runtime, EventRenderMode::Immediate)
        .await
        .unwrap();
}

async fn open(editor: &mut Editor, buffer: &mut RenderBuffer) {
    press(editor, buffer, KeyCode::F(2)).await;
    let shown = editor.current_buffer().file.clone().unwrap_or_default();
    assert!(shown.ends_with("heart.blood"), "{shown}");
    editor.service_blood(buffer).unwrap();
}

fn is_remembered(dir: &Path) -> bool {
    dir.join("state/first-blood").exists()
}

#[tokio::test]
async fn the_first_blood_file_bleeds_once_and_leaves_everything_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    let theme = editor.theme.clone();
    assert!(!is_remembered(dir.path()));
    open(&mut editor, &mut buffer).await;
    assert!(is_remembered(dir.path()));
    let message = editor.last_error.clone().unwrap_or_default();
    assert!(message.contains(":blood"), "{message}");

    let (mut painted, mut returns) = (0, false);
    while editor.blood_is_moving() {
        let blood = &editor.blood.motion.as_ref().unwrap().blood;
        assert!(blood.drying().is_some(), "it is calm without the setting");
        returns |= blood.returns();
        next_frame(&mut editor, &mut buffer);
        let shown = editor.previous_render_buffer.as_ref().unwrap();
        painted += usize::from(shown.cells != buffer.cells);
    }
    assert!(returns && painted > 60, "{returns} {painted}");
    let shown = editor.previous_render_buffer.as_ref().unwrap();
    assert!(shown.cells == buffer.cells);
    assert!(editor.theme == theme && !editor.wears_blood());
    assert_eq!(editor.committed_theme, "red.json");
    assert!(!editor.current_buffer().is_dirty());
    assert!(!dir.path().join("state/preferences.json").exists());

    // Never again, neither here nor after a restart.
    editor.user_opened_file(None);
    editor.service_blood(&mut buffer).unwrap();
    assert!(!editor.blood_is_moving());
    let (mut editor, mut buffer) = editor_in(dir.path());
    open(&mut editor, &mut buffer).await;
    assert!(!editor.blood_is_moving());
}

#[tokio::test]
async fn a_file_that_cannot_bleed_does_not_count() {
    type Case = (&'static str, fn(&mut Editor));
    let cases: [Case; 5] = [
        ("less motion", |it| it.config.agent.reduced_motion = true),
        ("over SSH", |it| it.blood.remote = Remote(true)),
        ("detached", |it| it.terminal_output_enabled = false),
        ("blood mode", |it| {
            it.toggle_blood_mode().unwrap();
            it.blood.motion = None;
        }),
        ("a window without motion", |it| it.native_window = true),
    ];
    for (case, prepare) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (mut editor, mut buffer) = editor_in(dir.path());
        prepare(&mut editor);
        open(&mut editor, &mut buffer).await;
        assert!(!editor.blood_is_moving(), "{case}");
        assert!(editor.take_bleeding().is_empty(), "{case}");
        assert!(!is_remembered(dir.path()), "{case}");
    }
}

#[tokio::test]
async fn only_blood_files_that_the_user_opens_bleed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    // Agents, plugins and sessions run actions without a key.
    let file = dir.path().join("heart.blood").display().to_string();
    let mut runtime = Runtime::new();
    editor
        .execute(&Action::OpenFile(file), &mut buffer, &mut runtime)
        .await
        .unwrap();
    editor.render(&mut buffer).unwrap();
    editor.service_blood(&mut buffer).unwrap();
    // The next key is for the file that is there already.
    press(&mut editor, &mut buffer, KeyCode::Char('x')).await;
    editor.service_blood(&mut buffer).unwrap();
    assert!(!editor.blood_is_moving());

    let notes = dir.path().join("notes.md").display().to_string();
    *editor.current_buffer_mut() = Buffer::new(Some(notes), PAGE_OF_CODE.into());
    editor.user_opened_file(None);
    editor.render(&mut buffer).unwrap();
    editor.service_blood(&mut buffer).unwrap();
    assert!(!editor.blood_is_moving() && !is_remembered(dir.path()));
}

#[tokio::test]
async fn it_waits_until_nothing_covers_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    press(&mut editor, &mut buffer, KeyCode::F(2)).await;
    let question = crate::ui::Confirmation::new_actions(
        &editor,
        "Quit",
        "Really?",
        "Yes",
        "No",
        Action::Refresh,
        Action::Refresh,
    );
    editor.current_dialog = Some(Box::new(question));
    editor.service_blood(&mut buffer).unwrap();
    assert!(!editor.blood_is_moving() && !is_remembered(dir.path()));
    editor.current_dialog = None;
    editor.render(&mut buffer).unwrap();
    editor.service_blood(&mut buffer).unwrap();
    assert!(editor.blood_is_moving() && is_remembered(dir.path()));
}

#[tokio::test]
async fn it_does_not_play_when_nothing_can_remember_it() {
    let dir = tempfile::tempdir().unwrap();
    // A file is where the folder has to be.
    std::fs::write(dir.path().join("state"), "").unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    open(&mut editor, &mut buffer).await;
    assert!(!editor.blood_is_moving());

    editor.preferences = PreferencesStore::in_memory();
    editor.user_opened_file(None);
    editor.service_blood(&mut buffer).unwrap();
    assert!(!editor.blood_is_moving());
}

#[tokio::test]
async fn using_blood_in_the_middle_wins() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    open(&mut editor, &mut buffer).await;
    for _ in 0..20 {
        next_frame(&mut editor, &mut buffer);
    }
    editor.toggle_blood_mode().unwrap();
    editor.render(&mut buffer).unwrap();
    assert!(editor.blood_is_moving());
    while editor.blood_is_moving() {
        let blood = &editor.blood.motion.as_ref().unwrap().blood;
        assert!(!blood.is_visit() && !blood.returns());
        next_frame(&mut editor, &mut buffer);
    }
    assert!(editor.wears_blood());
}

#[tokio::test]
async fn keys_work_while_it_bleeds() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    open(&mut editor, &mut buffer).await;
    for left in (0..PAGE_OF_CODE.lines().next().unwrap().len()).rev() {
        next_frame(&mut editor, &mut buffer);
        press(&mut editor, &mut buffer, KeyCode::Char('x')).await;
        let line = editor.current_buffer().get(0).unwrap();
        assert_eq!(line.trim_end_matches('\n').len(), left);
        assert!(editor.blood_is_moving());
    }
}

#[tokio::test]
async fn a_window_paints_it_once_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let (mut editor, mut buffer) = editor_in(dir.path());
    editor.native_window = true;
    editor.terminal_output_enabled = false;
    open(&mut editor, &mut buffer).await;
    assert!(!editor.has_bleeding() && !is_remembered(dir.path()));
    editor.set_window_shows_blood(true);
    editor.service_blood(&mut buffer).unwrap();
    assert!(matches!(
        editor.take_bleeding().as_slice(),
        [Bleeding::Visit(_)]
    ));
    assert!(is_remembered(dir.path()));
}

#[test]
fn only_one_of_two_programs_gets_to_play_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = || PreferencesStore::load(dir.path().join("state/preferences.json"));
    let (red, revide) = (store(), store());
    assert!(red.claim_once("first-blood"));
    assert!(!revide.claim_once("first-blood") && !red.claim_once("first-blood"));
}
