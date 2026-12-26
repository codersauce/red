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
        assert_eq!(motion.pane, Some((0, 0, 12, 6)));
        assert!(!motion.is_dry(0, 0));
        let painter = ctx.layer_painter(LayerId::background());
        for frame in 1..1200 {
            bleed.paint(&painter, grid, &lines, None, f64::from(frame) / 60.);
        }
        assert!(!bleed.is_moving());
    });
}

#[test]
fn a_moment_ends_when_its_pane_moves_and_a_spill_goes_on() {
    with_grid(|_, grid| {
        let lines = page(&["text"]);
        let pane = (0, 0, 12, 6);
        let start = |event| {
            let mut bleed = Bleed::default();
            bleed.start(vec![event], grid, &lines, Color32::BLACK, 0.);
            bleed
        };
        let moment = Bleeding::Moment {
            moment: Moment::Saved(1, 1),
            pane,
        };
        // The divider moved, or a dialog covers the pane.
        for now in [Some((0, 0, 9, 6)), None] {
            let mut bleed = start(moment.clone());
            bleed.stay_in(Some(pane));
            assert!(bleed.is_moving());
            bleed.stay_in(now);
            assert!(!bleed.is_moving());

            let mut spill = start(Bleeding::Spill((1, 1)));
            spill.stay_in(now);
            assert!(spill.is_moving());
        }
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
fn a_second_blood_starts_from_what_the_window_shows() {
    with_grid(|ctx, grid| {
        let lines = page(&["text"]);
        let mut bleed = Bleed::default();
        let spill = vec![Bleeding::Spill((0, 0))];
        bleed.start(spill, grid, &lines, Color32::WHITE, 0.);
        let painter = ctx.layer_painter(LayerId::background());
        for frame in 1..40 {
            bleed.paint(&painter, grid, &lines, None, f64::from(frame) / 60.);
        }
        let motion = bleed.motion.as_ref().unwrap();
        let shown: Vec<_> = (0..motion.cells())
            .map(|cell| {
                if motion.blood.since(cell) < 0. {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                }
            })
            .collect();
        assert!(shown.contains(&Color32::WHITE) && shown.contains(&Color32::BLACK));

        let drain = vec![Bleeding::Drain((0, 0))];
        bleed.start(drain, grid, &lines, Color32::BLACK, 0.65);
        let before = bleed.motion.as_ref().unwrap().before.as_ref().unwrap();
        for (cell, color) in shown.into_iter().enumerate() {
            assert_eq!(before.background(cell), color);
        }
    });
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

#[tokio::test(flavor = "current_thread")]
async fn a_picture_is_drawn_once_and_in_front_of_the_blood() {
    use red::{buffer::Buffer, config::Config, editor::*, lsp::LspManager};
    let dir = tempfile::tempdir().unwrap();
    let png = include_bytes!("../../../../images/revide/revide-64.png");
    std::fs::write(dir.path().join("logo.png"), png).unwrap();
    let config = "disable_ai=true\nmarkdown_images='kitty'\n[lsp]\nenabled=false";
    let config = Config::from_user_toml_with_overrides(config, &[]).unwrap();
    let theme = red::theme::load(&config.theme, dir.path()).unwrap();
    let notes = dir.path().join("notes.md").display().to_string();
    let text = "before\n![logo](logo.png)\nafter\n".to_string();
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        60,
        20,
        config,
        theme,
        vec![Buffer::new(Some(notes), text)],
    )
    .unwrap();
    let run = tokio::task::LocalSet::new();
    let presentation = run
        .run_until(async {
            let mut core = DetachedEditorCore::embedded(editor).await.unwrap();
            for _ in 0..500 {
                let _ = core.tick().await;
                let presentation = core.presentation();
                if !presentation.images.is_empty() {
                    return presentation;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("the picture never loaded");
        })
        .await;

    let ctx = Context::default();
    let lines = page(&["before"]);
    ctx.begin_pass(Default::default());
    let mut scene = crate::scene::Scene::default();
    scene.update(&ctx, presentation, &lines, false);
    let _ = ctx.end_pass();
    for bleeding in [false, true] {
        ctx.begin_pass(Default::default());
        let grid = Grid::new(&ctx, Rect::from_min_size(Pos2::ZERO, vec2(600., 400.)), 16.);
        scene.images_later = bleeding;
        let painter = ctx.layer_painter(LayerId::background());
        scene.paint(&painter, &grid, &lines, None);
        painter.circle_filled(Pos2::ZERO, 9., Color32::RED);
        if bleeding {
            scene.paint_images(&painter, &grid);
        }
        let shapes: Vec<_> = ctx.end_pass().shapes.into_iter().map(|s| s.shape).collect();
        let drop = shapes
            .iter()
            .position(|s| matches!(s, Shape::Circle(_)))
            .unwrap();
        let pictures: Vec<_> = (0..shapes.len())
            .filter(
                |i| matches!(&shapes[*i], Shape::Mesh(m) if m.texture_id != TextureId::default()),
            )
            .collect();
        assert_eq!(pictures.len(), 1);
        assert_eq!(pictures[0] > drop, bleeding);
    }
}
