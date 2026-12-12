use super::*;
use crate::{bridge::Request, settings::tests::source, App};

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        modifiers,
        pressed: true,
        repeat: false,
    }
}

fn frame(app: &mut App, ctx: &Context, events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100., 740.))),
            events,
            ..Default::default()
        },
        |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()),
    )
}

#[test]
fn embedded_settings_own_input_until_dismissed_and_save_only_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let source = source(dir.path(), Default::default());
    let ctx = Context::default();
    let mut app = App {
        source: Some(source.clone()),
        ..Default::default()
    };
    frame(&mut app, &ctx, vec![key(Key::Comma, Modifiers::COMMAND)]);
    frame(&mut app, &ctx, vec![]);
    assert!(app.dialog.is_some());
    frame(&mut app, &ctx, vec![key(Key::F, Modifiers::COMMAND)]);
    frame(&mut app, &ctx, vec![Event::Text("font_size".into())]);
    frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        app.dialog.as_ref().unwrap().inspect(|d| d.page),
        Page::Appearance
    );
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![key(Key::A, Modifiers::COMMAND)]);
    for digit in "21.5".chars() {
        frame(&mut app, &ctx, vec![Event::Text(digit.to_string())]);
    }
    frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        app.dialog.as_ref().unwrap().inspect(|d| d.draft.font_size),
        21.5
    );
    frame(&mut app, &ctx, vec![key(Key::W, Modifiers::COMMAND)]);
    assert!(app.dialog.as_ref().unwrap().inspect(|d| d.confirm));
    assert!(!source.path().exists());
    frame(&mut app, &ctx, vec![key(Key::S, Modifiers::COMMAND)]);
    assert!(app.dialog.is_none());
    assert_eq!(source.editable().unwrap().0.font_size, 21.5);
    assert!(app
        .pending
        .iter()
        .all(|e| matches!(e, Request::Resize(..) | Request::Focus(_))));
    frame(&mut app, &ctx, vec![Event::Text("i".into())]);
    assert!(matches!(app.pending.back(), Some(Request::Input(_))));
}

#[test]
fn dirty_reload_distinguishes_own_save_and_retains_conflicting_draft() {
    let dir = tempfile::tempdir().unwrap();
    let source = source(dir.path(), Default::default());
    let ctx = Context::default();
    let mut d = Dialog::open(&ctx, &source, false, Page::Motion).unwrap();
    d.draft.padding = 16.;
    d.external_change(&source, false);
    assert!(!d.stale);
    std::fs::write(source.path(), "padding=12").unwrap();
    d.external_change(&source, false);
    assert!(d.stale);
    let active = d.base.clone();
    ctx.begin_pass(Default::default());
    assert!(!d.show(&ctx, &source, &active, Command::Save, false));
    let _ = ctx.end_pass();
    assert!(d.error.is_some());
    assert_eq!(d.draft.padding, 16.);
    d.refresh(&source);
    assert_eq!(d.draft.padding, 12.);
    assert!(!d.dirty());
}

#[test]
fn native_settings_keep_editor_live_and_close_only_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let mut app = App {
        source: Some(source(dir.path(), Default::default())),
        ..Default::default()
    };
    let id = window::viewport_id();
    let mut output = frame(&mut app, &ctx, vec![key(Key::Comma, Modifiers::COMMAND)]);
    let child = output.viewport_output.remove(&id).expect("separate window");
    assert!(child.class == ViewportClass::Deferred);
    assert_eq!(child.builder.title.as_deref(), Some(window::TITLE));
    frame(&mut app, &ctx, vec![Event::Text("i".into())]);
    assert!(matches!(app.pending.back(), Some(Request::Input(_))));
    let mut input = RawInput {
        viewport_id: id,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(752., 604.))),
        events: vec![key(Key::W, Modifiers::COMMAND)],
        ..Default::default()
    };
    input.viewports.insert(
        id,
        ViewportInfo {
            parent: Some(ViewportId::ROOT),
            ..Default::default()
        },
    );
    let callback = child.viewport_ui_cb.unwrap();
    let _ = ctx.run(input, |ctx| callback(ctx));
    frame(&mut app, &ctx, vec![]);
    assert!(app.dialog.is_none());
    assert!(!app.pending.iter().any(|r| matches!(r, Request::Action(_))));
}

#[test]
fn chooser_reloads_the_base_without_starting_an_editor_or_consuming_an_invalid_path() {
    use clap::Parser;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("new project");
    std::fs::create_dir(&project).unwrap();
    let src = source(dir.path(), Default::default());
    std::fs::write(src.path(), "remember_workspaces = false").unwrap();
    let settings = src.editable().unwrap().0;
    let ctx = Context::default();
    let mut app = App {
        chooser: Some(Chooser::new(&ctx, &settings)),
        source: Some(src.clone()),
        launch: Some(crate::bridge::Launch {
            args: red::cli::Args::parse_from(["revide"]),
            config: Box::new(src.load().unwrap()),
            source: src.clone(),
            remember_workspace: false,
        }),
        settings,
        ..Default::default()
    };
    frame(&mut app, &ctx, vec![]);
    let mut draft = app.settings.clone();
    draft.default_directory = dir.path().display().to_string();
    src.save(&app.settings, &draft).unwrap();
    frame(&mut app, &ctx, vec![Event::Text("missing folder".into())]);
    frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(app.settings.default_directory, draft.default_directory);
    assert!(app.chooser.is_some() && app.bridge.is_none());
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    frame(&mut app, &ctx, vec![Event::Text("new project".into())]);
    frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    let launch = app
        .launch
        .as_ref()
        .expect("editor launch deferred until the next frame");
    assert_eq!(launch.args.root.as_deref(), project.to_str());
    assert!(!launch.remember_workspace);
    assert!(app.pending.is_empty());
    assert!(app.chooser.is_none() && app.bridge.is_none());
}

#[test]
fn retry_preserves_the_requested_files_and_does_not_restart_a_running_editor() {
    use clap::Parser;
    let ctx = Context::default();
    let dir = tempfile::tempdir().unwrap();
    let source = source(dir.path(), Default::default());
    let args = red::cli::Args::parse_from([
        "revide",
        "--root",
        dir.path().to_str().unwrap(),
        "config",
        "file with spaces",
    ]);
    let mut app = App {
        source: Some(source),
        ..Default::default()
    };
    app.prepare_launch(&ctx, args, Err(anyhow::anyhow!("bad config")));
    assert!(app.failed_open.is_some() && app.error.is_some() && app.launch.is_none());
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![key(Key::R, Modifiers::COMMAND)]);
    assert!(app.failed_open.is_none() && app.error.is_none());
    let launch = app.launch.take().unwrap();
    assert_eq!(launch.args.root.as_deref(), dir.path().to_str());
    assert_eq!(launch.args.files, ["config", "file with spaces"]);
    app.error = Some(Problem::editor(&ctx, "editor stopped".into(), None));
    frame(&mut app, &ctx, vec![key(Key::R, Modifiers::COMMAND)]);
    assert!(app.launch.is_none() && app.error.is_some());
}
