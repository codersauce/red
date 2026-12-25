use super::*;

#[tokio::test]
async fn arrows_follow_a_resize_and_vanish_with_their_target() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let id = h.terminal().handle;
    h.ask("how do I make it bigger?").await;
    h.answer(&format!(
        ">point divider w{id} | drag this line\n>point w999999 | nowhere\nDrag the line."
    ))
    .await;
    assert!(h.shows("drag this line"), "{:#?}", h.rows());
    assert!(!h.shows("nowhere"));
    let line = |h: &Harness| {
        let target = Target::Divider(Some(id));
        h.editor.guide_target(&h.screen, &target).unwrap().y
    };
    let label = |h: &Harness| {
        h.rows()
            .iter()
            .position(|row| row.contains("drag this line"))
            .unwrap()
    };
    let (first, first_label) = (line(&h), label(&h));
    h.run(Action::ResizeWindowUp(6)).await;
    h.settle().await;
    assert_ne!(line(&h), first);
    assert_ne!(label(&h), first_label);
    assert!(label(&h).abs_diff(line(&h)) <= 2);

    h.run(Action::CloseWindow).await;
    h.settle().await;
    assert!(!h.shows("drag this line"), "{:#?}", h.rows());
}

#[tokio::test]
async fn wakes_and_leaves_without_a_trace_and_never_holds_up_the_keyboard() {
    let mut h = Harness::lively();
    h.settle().await;
    let before = h.screen.cells.clone();

    h.guide_key().await;
    assert!(h.editor.guide_is_moving());
    assert!(!h.shows("Ask how"), "it unfolds first: {:#?}", h.rows());
    // The first letter is not lost, and ends the waking.
    h.chars("hi").await;
    assert!(h.shows("› hi"), "{:#?}", h.rows());

    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    if h.editor.guide_is_open() {
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    }
    assert!(!h.editor.guide_is_open());
    h.rest().await;
    assert!(h.screen.cells == before, "{:#?}", h.rows());

    // A key while it leaves goes to the editor, and nothing of the layer stays.
    h.guide_key().await;
    h.rest().await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("j").await;
    assert_eq!(h.editor.window_manager.active_window().unwrap().cy, 1);
    h.rest().await;
    assert!(!h.shows("Flare"), "{:#?}", h.rows());
}

#[tokio::test]
async fn the_light_goes_to_what_changed_and_comes_back_cool() {
    let (mut h, _) = with_code().await;
    h.editor.config.agent.reduced_motion = false;
    h.editor.guide.motion.no_surprises();
    h.ask("comment out main").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nQuiet now.")
        .await;
    let places = h.editor.guide.motion.take_lit();
    let lines = places.iter().find_map(|(place, tone)| match place {
        Place::Lines(_, lines) if lines.len() > 1 => Some((lines.clone(), *tone)),
        _ => None,
    });
    let (lines, tone) = lines.unwrap_or_else(|| panic!("{places:?} {:#?}", h.rows()));
    assert_eq!((lines.start, tone), (62, Tone::Ember));
    h.rest().await;
    assert!(h.editor.guide.motion.places().is_empty());

    h.short_key('u').await;
    let places = h.editor.guide.motion.take_lit();
    let back = (places[0].0.clone(), places[0].1);
    assert!(matches!(back, (Place::Lines(_, back), Tone::Ash) if back == lines));
    h.rest().await;
}

#[tokio::test]
async fn a_new_window_lights_up_and_a_pointer_names_its_target_last() {
    let mut h = Harness::lively();
    h.ask("open a terminal").await;
    h.answer(">do terminal.new right\nThere.").await;
    let id = h.terminal().handle;
    let places = h.editor.guide.motion.take_lit();
    assert_eq!(places, vec![(Place::Window(WindowId(id)), Tone::Ember)]);
    h.rest().await;

    h.ask("where is it").await;
    h.answer(&format!(">point w{id} | right here\nThere."))
        .await;
    // A busy computer can take longer to draw than the light to travel. Try again then.
    let mut on_its_way = false;
    for _ in 0..100 {
        let leaves = Instant::now();
        h.editor.guide.arrows[0].since = leaves;
        h.settle().await;
        if leaves.elapsed() < FLY {
            on_its_way = !h.shows("right here");
            break;
        }
    }
    assert!(on_its_way, "the light travels first: {:#?}", h.rows());
    h.rest().await;
    assert!(h.shows("right here"), "{:#?}", h.rows());
}

#[tokio::test]
async fn a_question_that_loses_something_stays_plain() {
    let mut h = Harness::lively();
    h.ask("save it").await;
    h.answer(">do file.save").await;
    h.settle().await;
    assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
    h.rest().await;
    assert!(h.editor.guide.motion.take_lit().is_empty());
}

#[tokio::test]
async fn with_reduced_motion_nothing_moves() {
    let mut h = Harness::new();
    h.guide_key().await;
    assert!(h.shows("Ask how"));
    assert!(!h.editor.guide_is_moving());
    h.ask("open a terminal").await;
    assert!(h.shows("thinking…"), "{:#?}", h.rows());
    h.answer(">do terminal.new right\nThere.").await;
    assert!(!h.editor.guide_is_moving());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(!h.shows("Flare"));
}
