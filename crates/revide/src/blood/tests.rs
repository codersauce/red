use super::*;
use red::{editor::native::blood::Moment, headless::StyledSpan};

fn page(rows: &[&str]) -> Vec<Option<LinePatch>> {
    rows.iter()
        .enumerate()
        .map(|(row, text)| {
            Some(LinePatch {
                row,
                text: (*text).into(),
                spans: vec![StyledSpan {
                    text: (*text).into(),
                    style: Style::default(),
                }],
            })
        })
        .collect()
}

fn with_grid(test: impl FnOnce(&Context, &Grid)) {
    let ctx = Context::default();
    ctx.begin_pass(Default::default());
    let grid = Grid::new(&ctx, Rect::from_min_size(Pos2::ZERO, vec2(400., 300.)), 16.);
    test(&ctx, &grid);
    let _ = ctx.end_pass();
}

/// Letters that `paint` draws, by the cell they stand in.
fn drawn(ctx: &Context, grid: &Grid, paint: impl FnOnce(&Painter)) -> Vec<(usize, String)> {
    ctx.begin_pass(Default::default());
    paint(&ctx.layer_painter(LayerId::background()));
    let mut letters = Vec::new();
    for shape in ctx.end_pass().shapes {
        if let Shape::Text(text) = shape.shape {
            let x = text.pos.x + text.galley.size().x / 2.;
            let column = (x - grid.pos(0, 0).x) / grid.cell.x;
            letters.push((column as usize, text.galley.text().to_owned()));
        }
    }
    letters
}

#[test]
fn a_spill_only_ever_draws_the_text_of_the_editor() {
    let (old, new) = ("COMMAND  main", "NORMAL  main");
    let ctx = Context::default();
    ctx.begin_pass(Default::default());
    let area = Rect::from_min_size(Pos2::ZERO, vec2(400., 300.));
    let grid = Grid::new(&ctx, area, 16.);
    let _ = ctx.end_pass();
    for event in [Bleeding::Spill((30, 4)), Bleeding::Drain((30, 4))] {
        let mut bleed = Bleed::default();
        bleed.start(vec![event], &grid, &page(&[old]), Color32::BLACK, 0.);
        let mut most = 0;
        for frame in 1..1200 {
            let letters = drawn(&ctx, &grid, |painter| {
                bleed.paint(painter, &grid, &page(&[new]), None, f64::from(frame) / 60.);
            });
            for (column, letter) in &letters {
                assert_eq!(new.get(*column..column + 1), Some(letter.as_str()));
            }
            let mut columns: Vec<_> = letters.iter().map(|letter| letter.0).collect();
            columns.dedup();
            most = most.max(columns.len());
        }
        assert_eq!(most, 10, "every letter needs its old color at first");
        assert!(!bleed.is_moving(), "the blood has to end");
    }
}

#[test]
fn changed_text_gets_the_plain_colors_of_the_old_page() {
    with_grid(|_, grid| {
        let mut lines = page(&["ab"]);
        let red = Style {
            fg: Some(RED),
            ..Style::default()
        };
        lines[0].as_mut().unwrap().spans[0].style = red.clone();
        let page = Page::new(grid, &lines, Color32::WHITE);
        assert_eq!(page.style(0, "a"), &red);
        assert_eq!(page.style(1, "x"), &page.plain);
        // Dark letters on white paper.
        assert!(rgb(page.plain.fg, Color32::WHITE).intensity() < 0.3);
        assert_eq!(page.background(0), Color32::WHITE);
    });
}

#[test]
fn moments_stay_in_their_pane_and_end() {
    with_grid(|ctx, grid| {
        let lines = page(&["let a = 1;", "let b = 2;"]);
        let mut bleed = Bleed::default();
        let letters = vec![(0, 1, "l".into()), (1, 1, "e".into())];
        let moment = Bleeding::Moment {
            moment: Moment::Cut(letters),
            pane: (0, 0, 12, 6),
        };
        bleed.start(vec![moment], grid, &lines, Color32::BLACK, 0.);
        let motion = bleed.motion.as_ref().unwrap();
        assert!(motion.before.is_none());
        assert_eq!(motion.pane, Some(cells(grid, 0..12, 0..6)));
        assert!(!motion.is_dry(0, 0));
        let painter = ctx.layer_painter(LayerId::background());
        for frame in 1..1200 {
            bleed.paint(&painter, grid, &lines, None, f64::from(frame) / 60.);
        }
        assert!(!bleed.is_moving());
    });
}

#[test]
fn nothing_is_drawn_when_nothing_moves() {
    let ctx = Context::default();
    let mut bleed = Bleed::default();
    let lines = page(&["text"]);
    let area = Rect::from_min_size(Pos2::ZERO, vec2(400., 300.));
    // Shapes, and the time until the window wants to draw again.
    let mut paint = |event: Option<Bleeding>, now: f64| {
        ctx.begin_pass(RawInput {
            time: Some(now),
            ..Default::default()
        });
        pacing::begin(&ctx);
        let grid = Grid::new(&ctx, area, 16.);
        bleed.start(
            event.into_iter().collect(),
            &grid,
            &lines,
            Color32::BLACK,
            now,
        );
        let painter = ctx.layer_painter(LayerId::background());
        bleed.paint(&painter, &grid, &lines, None, now);
        let output = ctx.end_pass();
        (
            output.shapes.len(),
            output.viewport_output[&ViewportId::ROOT].repaint_delay,
        )
    };
    paint(None, 0.);
    assert_eq!(paint(None, 1.), (0, Duration::MAX));
    let (_, delay) = paint(Some(Bleeding::Spill((3, 3))), 2.);
    assert!(delay < Duration::from_millis(100));
    // Longer than any spill.
    for frame in 1..1800 {
        paint(None, 2. + f64::from(frame) / 60.);
    }
    assert_eq!(paint(None, 60.), (0, Duration::MAX));
}

#[test]
fn a_new_size_ends_the_blood() {
    with_grid(|ctx, grid| {
        let lines = page(&["text"]);
        let mut bleed = Bleed::default();
        let spill = vec![Bleeding::Spill((0, 0))];
        bleed.start(spill, grid, &lines, Color32::BLACK, 0.);
        let small = Grid::new(ctx, Rect::from_min_size(Pos2::ZERO, vec2(200., 90.)), 16.);
        let painter = ctx.layer_painter(LayerId::background());
        bleed.paint(&painter, &small, &lines, None, 0.1);
        assert!(!bleed.is_moving());
    });
}
