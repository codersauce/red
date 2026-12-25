use super::*;
use crate::editor::ACTION_DISPATCHER;

#[tokio::test]
async fn jumps_to_a_function_from_the_terminal_and_back() {
    let (mut h, file) = with_code().await;
    h.ask("jump to the main method").await;
    h.answer(">do cursor.go_to | main\nHere is main.").await;
    assert_eq!(h.editor.window().id.0, file);
    assert_eq!(h.editor.buffer_line(), 62);
    assert_eq!(h.editor.window().cx, 3);
    assert!(h.shows("main, line 63 of code.rs"), "{:#?}", h.rows());
    assert!(h.shows("fn main() {"));
    assert!(h.editor.guide_has_keyboard());
    assert!(h.editor.current_dialog.is_none());

    h.short_key('u').await;
    assert!(h.terminal().focused);
    let window = h.editor.window_manager.window(WindowId(file)).unwrap();
    assert_eq!(window.cursor_line(), 0);
}

#[tokio::test]
async fn goes_to_a_line_and_says_when_a_name_is_not_there() {
    let (mut h, _) = with_code().await;
    h.ask("line 5").await;
    h.answer(">do cursor.go_to | 5\n").await;
    assert_eq!(h.editor.buffer_line(), 4);
    h.ask("go to the parser").await;
    h.answer(">do cursor.go_to | no_such_parser\nI jumped to the parser.")
        .await;
    assert_eq!(h.editor.buffer_line(), 4);
    assert!(
        h.shows("No “no_such_parser” in this project"),
        "{:#?}",
        h.rows()
    );
    assert!(!h.shows("I jumped"));
    // `u` still belongs to the jump before.
    assert!(h.editor.guide_can_undo());

    // Part of a name is not the name: offered, never taken for it.
    h.ask("jump to quuxly").await;
    h.answer(">do cursor.go_to | quuxly\nI jumped to quuxly.")
        .await;
    assert_eq!(h.editor.buffer_line(), 4);
    assert!(h.shows("No “quuxly” in this project"), "{:#?}", h.rows());
    assert!(h.shows("1 Go to quuxly_helper"), "{:#?}", h.rows());
    h.short_key('1').await;
    assert_eq!(h.editor.buffer_line(), 60);
}

#[tokio::test]
async fn opens_the_file_that_has_it_and_comes_back() {
    let project = tempfile::tempdir().unwrap();
    // Not the enclosing repository: the test project is one of its own.
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(git.success());
    for (path, text) in [
        (
            "src/editor.rs",
            "fn remain() {}\nfn completion_main_edit() {}\n",
        ),
        ("src/main.rs", "mod editor;\n\nfn main() {}\n"),
        ("examples/demo.rs", "fn main() {}\n"),
        ("tools/other/src/main.rs", "fn main() {}\n"),
        ("src/notes.rs", "// fn main() is elsewhere\n"),
    ] {
        let path = project.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut h = Harness::new();
    let open = project.path().join("src/editor.rs");
    h.run(Action::OpenFile(open.to_string_lossy().into_owned()))
        .await;
    h.run(Action::MoveTo(3, 2)).await;
    h.settle().await;
    let name = |h: &Harness| h.editor.guide_sight().windows[0].name.clone();

    h.ask("jump to the main method").await;
    h.answer(">do cursor.go_to | main\nHere it is.").await;
    assert_eq!(name(&h), "main.rs");
    assert_eq!(h.editor.buffer_line(), 2);
    assert!(h.shows("Opened src/main.rs, line 3"), "{:#?}", h.rows());
    assert!(
        h.shows("1 main in tools/other/src/main.rs"),
        "{:#?}",
        h.rows()
    );
    assert!(h.shows("2 main in examples/demo.rs"), "{:#?}", h.rows());

    h.short_key('2').await;
    assert_eq!(name(&h), "demo.rs");

    // Plugins draw the bar above a window, so they have to hear about the undo.
    let plugin = project.path().join("listener.lua");
    std::fs::write(
        &plugin,
        "local red = require(\"red\")\n\
         red.on(\"window:buffer_changed\", function(ctx) ctx.ui.message(\"switched\") end)\n",
    )
    .unwrap();
    let registry = &mut h.editor.plugin_registry;
    registry.add("listener", &plugin.to_string_lossy());
    registry.initialize(&mut h.runtime).await.unwrap();
    while ACTION_DISPATCHER.try_recv_request().is_some() {}
    h.short_key('u').await;
    let heard = std::iter::from_fn(|| ACTION_DISPATCHER.try_recv_request())
        .any(|request| {
            matches!(request, PluginRequest::Action(Action::Print(text)) if text == "switched")
        });
    assert!(heard, "plugins were not told");
    assert_eq!(name(&h), "editor.rs");
    assert_eq!(h.editor.buffer_line(), 1);
    assert_eq!(h.editor.window().cx, 3);
    assert_eq!(h.geometry().len(), 1);
}

#[tokio::test]
async fn does_not_edit_elsewhere_when_the_place_was_not_found() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    h.ask("comment out parse_everything").await;
    h.answer(">do cursor.go_to | parse_everything\n>do edit.comment\n>do file.save\nDone.")
        .await;
    assert_eq!(h.text(file), before);
    assert!(
        h.shows("not done, because of the step before"),
        "{:#?}",
        h.rows()
    );
    assert!(h.editor.current_dialog.is_none());
    assert!(!h.shows("Done."));
}

/// The file on disk still has the function, but the user renamed it and did not save.
#[tokio::test]
async fn an_open_file_with_changes_decides_what_it_defines() {
    let project = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(git.success());
    let path = |name: &str| project.path().join(name).to_string_lossy().into_owned();
    std::fs::write(path("start.rs"), "fn start() {}\n").unwrap();
    std::fs::write(path("parts.rs"), "fn first() {}\nfn launch() {}\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path("parts.rs"))).await;
    h.run(Action::MoveTo(3, 2)).await;
    h.run(Action::InsertString("old_".into())).await;
    let parts = h.editor.buffer_manager.active_index();
    let changed = h.editor.buffer_manager[parts].contents();
    assert!(changed.contains("old_launch"), "{changed}");
    h.run(Action::OpenFile(path("start.rs"))).await;
    h.settle().await;

    h.ask("comment out launch").await;
    h.answer(">do cursor.go_to | launch\n>do edit.comment all\nDone.")
        .await;
    assert!(h.shows("No “launch” in this project"), "{:#?}", h.rows());
    assert_eq!(h.editor.buffer_manager[parts].contents(), changed);
    assert_eq!(h.editor.current_buffer().contents(), "fn start() {}\n");

    // The new name is only in that file, which is not saved and not in sight. Another
    // file on disk has it too, and the open one wins.
    std::fs::write(path("more.rs"), "\n\nfn old_launch() {}\n").unwrap();
    for place in ["old_launch", "old_launch in parts.rs"] {
        h.ask("go to old_launch").await;
        h.answer(&format!(">do cursor.go_to | {place}\nThere it is."))
            .await;
        assert_eq!(h.editor.buffer_manager.active_index(), parts, "{place}");
        assert_eq!(h.editor.buffer_line(), 1);
        assert_eq!(h.editor.buffer_manager[parts].contents(), changed);
        assert!(h.shows("parts.rs, line 2"), "{:#?}", h.rows());
        assert_eq!(h.shows("old_launch in more.rs"), place == "old_launch");
        h.short_key('u').await;
        assert_eq!(h.editor.current_buffer().contents(), "fn start() {}\n");
    }
}

#[tokio::test]
async fn a_line_that_the_file_does_not_have_is_no_place_to_edit() {
    let (mut h, _, right) = two_files().await;
    let before = h.text(right);
    h.ask("x").await;
    h.answer(">do cursor.go_to | 500\n>do edit.comment\n>do edit.join 2\nDone.")
        .await;
    assert_eq!(h.text(right), before);
    assert!(h.shows("has no line 500"), "{:#?}", h.rows());
}

/// The first edit makes the function shorter, so the second one must not go on with its
/// old length into the code below it.
#[tokio::test]
async fn a_second_edit_of_a_definition_takes_the_lines_that_it_has_now() {
    let code = "fn main() {\n    a();\n}\nfn after() {}\nfn last() {}\n";
    let joined = "fn main() { a(); }\nfn after() {}\nfn last() {}\n";
    let twice = format!("{code}mod other {{\n    fn main() {{}}\n}}\n");
    let joined_twice = twice.replace(code, joined);
    for (code, steps, wanted, refused) in [
        // It is looked up again, however often.
        (
            code,
            "edit.join all\n>do edit.comment all",
            joined.replace("fn main", "// fn main"),
            false,
        ),
        // It is a comment now, so there is no definition any more.
        (
            code,
            "edit.comment all\n>do edit.join all",
            "// fn main() {\n//     a();\n// }\nfn after() {}\nfn last() {}\n".into(),
            true,
        ),
        // With two of that name, it is not certain which one this is.
        (
            &twice,
            "edit.join all\n>do edit.comment all",
            joined_twice,
            true,
        ),
    ] {
        let mut h = Harness::new();
        h.show("/private/place/code.rs", code).await;
        let file = h.active();
        h.ask("x").await;
        h.answer(&format!(">do cursor.go_to | main\n>do {steps}\nDone."))
            .await;
        assert_eq!(h.text(file), wanted, "{steps}");
        assert_eq!(h.shows("Go to a function or type first"), refused);
        h.short_key('u').await;
        assert_eq!(h.text(file), code, "{steps}");
    }
}

/// An edit is meant for the place where the step before it left the cursor.
#[tokio::test]
async fn an_edit_stops_if_someone_else_changed_its_place() {
    for (meanwhile, added) in [
        (None, 0),
        (Some(Action::InsertString("new\n".into())), 1),
        (Some(Action::MoveDown), 0),
    ] {
        for (steps, asks) in [
            ("edit.join 2", false),
            // The change can also come while red asks.
            ("panel.layout_reset\n>do edit.join 2", true),
            // A split shows the same uncertain place.
            ("window.split_vertical\n>do edit.join 2", false),
        ] {
            for goes_again in [false, true] {
                let mut h = Harness::new();
                h.show("/private/place/a.txt", "one\ntwo\nthree\nfour\nfive\n")
                    .await;
                let file = h.active();
                h.ask("x").await;
                let turn = h.editor.guide.request.turn;
                h.stream(turn, ">do cursor.go_to | 2\n").await;
                assert_eq!(h.editor.buffer_line(), 1);
                if let Some(action) = meanwhile.clone().filter(|_| !asks) {
                    h.run(action).await;
                }
                let steps = match goes_again {
                    true => steps.replace("edit.join", "cursor.go_to | 2\n>do edit.join"),
                    false => steps.to_string(),
                };
                h.answer(&format!(">do {steps}\nDone.")).await;
                assert_eq!(h.editor.guide.consent.asking.is_some(), asks);
                if asks {
                    if let Some(action) = meanwhile.clone() {
                        h.run(action).await;
                    }
                    h.say_yes().await;
                }
                let joined = h.text(file).lines().count() == 4 + added;
                let wanted = meanwhile.is_none() || goes_again;
                assert_eq!(joined, wanted, "{meanwhile:?} {steps} {:#?}", h.rows());
                assert_eq!(h.shows("in the meantime"), !wanted, "{:#?}", h.rows());
            }
        }
    }
}

#[test]
fn a_line_is_found_again_only_if_that_is_certain() {
    let old = Rope::from_str("one\n}\ntwo\n}\n\nthree\n");
    let find = |line, new: &str| line_after_changes(&old, line, &Rope::from_str(new));
    assert_eq!(find(3, "one\n}\ntwo\n}\n\nthree\n"), Some(3));
    assert_eq!(find(3, "one\n}\ntwo\n}\n\nmore\nthree\n"), Some(3));
    assert_eq!(find(2, "new\none\n}\ntwo\n}\n"), Some(3));
    assert_eq!(find(3, "new\none\n}\ntwo\n}\n"), None);
    assert_eq!(find(4, "new\none\n\n"), None);
    assert_eq!(find(2, "new\ntwo\ntwo\n"), None);
    assert_eq!(find(2, "gone\n"), None);
    assert_eq!(find(2, ""), None);
}

/// Its lines are looked up again, but that is no answer to what someone else wrote there.
#[tokio::test]
async fn a_whole_definition_that_an_agent_changed_is_left_alone() {
    for agent in [false, true] {
        let mut h = Harness::new();
        let code = "fn main() {\n    a();\n}\n";
        h.show("/private/place/code.rs", code).await;
        let file = h.active();
        h.ask("comment out main").await;
        let turn = h.editor.guide.request.turn;
        h.stream(turn, ">do cursor.go_to | main\n").await;
        if agent {
            // Below the first line, so the cursor is still on the definition.
            let changed = code.replace("a();", "a();\n    b();");
            let hunks = crate::editing::line_hunks(code, &changed);
            h.editor.begin_transaction("agent edit");
            h.editor.replace_with_line_hunks(&hunks);
            h.editor.commit_transaction_id().expect("a change");
            assert_eq!(h.editor.buffer_line(), 0);
        }
        let text = h.text(file);
        h.answer(">do edit.comment all\nDone.").await;
        assert_eq!(h.text(file) == text, agent, "{:#?}", h.rows());
        assert_eq!(h.shows("changed in the meantime"), agent, "{:#?}", h.rows());
    }
}
