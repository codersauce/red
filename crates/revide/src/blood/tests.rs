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
    for event in [Bleeding::Spill, Bleeding::Drain, Bleeding::Visit] {
        let event = event((30, 4));
        let mut bleed = Bleed::default();
        bleed.start(vec![event], &grid, &page(&[old]), Color32::BLACK, 0.);
        let mut most = 0;
        for frame in 1..1200 {
            let letters = drawn(&ctx, &grid, |painter| {
                bleed.paint(
                    painter,
                    &grid,
                    &page(&[new]),
                    Color32::BLACK,
                    None,
                    f64::from(frame) / 60.,
                );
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
        assert_eq!(page.cells[0].background, Color32::WHITE);
    });
}

#[test]
fn blanks_keep_the_background_of_their_line() {
    with_grid(|_, grid| {
        let mut lines = page(&["a b  "]);
        lines[0].as_mut().unwrap().spans[0].style.bg = Some(RED);
        let page = Page::new(grid, &lines, Color32::WHITE);
        let red = rgb(Some(RED), Color32::WHITE);
        let colors: Vec<_> = page.cells[..6].iter().map(|cell| cell.background).collect();
        assert_eq!(colors, [red, red, red, red, red, Color32::WHITE]);
    });
}

#[test]
fn the_page_and_its_margin_change_together_and_without_an_edge() {
    let (paper, ink) = (
        Color32::from_rgb(250, 249, 247),
        Color32::from_rgb(10, 9, 9),
    );
    let ctx = Context::default();
    ctx.begin_pass(Default::default());
    let window = Rect::from_min_size(Pos2::ZERO, vec2(420., 320.));
    let grid = Grid::new(&ctx, window.shrink(10.), 16.);
    let _ = ctx.end_pass();
    let lines = page(&["text"]);
    for (event, old, new) in [
        (Bleeding::Spill((9, 4)), paper, ink),
        (Bleeding::Drain((9, 4)), ink, paper),
    ] {
        let mut bleed = Bleed::default();
        bleed.start(vec![event], &grid, &lines, old, 0.);
        let (mut started, mut finished) = (false, false);
        for frame in 1..1200 {
            ctx.begin_pass(Default::default());
            let painter = ctx
                .layer_painter(LayerId::background())
                .with_clip_rect(window);
            let now = f64::from(frame) / 60.;
            bleed.paint(&painter, &grid, &lines, new, None, now);
            let shapes = ctx.end_pass().shapes;
            let Some(motion) = &bleed.motion else {
                finished = true;
                break;
            };
            // The last cell and its margin are far away from the cursor.
            let dry = motion.blood.since(motion.cells() - 1) < 0.;
            let mesh = shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) => Some(mesh),
                _ => None,
            });
            let Some(mesh) = mesh else {
                continue;
            };
            let mut places = std::collections::HashMap::new();
            let mut corner = None;
            for vertex in &mesh.vertices {
                assert!(vertex.color.is_opaque());
                assert!(window.expand(0.1).contains(vertex.pos));
                // Neighbors agree on the color of the corner that they share.
                let place = (vertex.pos.x.to_bits(), vertex.pos.y.to_bits());
                let color = *places.entry(place).or_insert(vertex.color);
                assert_eq!(color, vertex.color, "{:?}", vertex.pos);
                if vertex.pos == window.max {
                    corner = Some(color);
                }
            }
            if dry {
                // Up to the edge of the window.
                assert_eq!(corner, Some(old));
                started = true;
            }
        }
        assert!(started && finished);
    }
}

#[test]
fn letters_stay_readable_while_the_page_changes() {
    let light = Color32::from_rgb(250, 249, 247);
    let dark = Color32::from_rgb(10, 9, 9);
    let comment = Color::Rgb {
        r: 130,
        g: 128,
        b: 135,
    };
    for (old, new) in [(light, dark), (dark, light), (dark, dark)] {
        for step in 0..120 {
            let tide = Tide::after(step as f32 / 100., false);
            let papers = [tide.paper(old, new); 4];
            for (own, plain) in [(comment, old), (comment, new)] {
                let ink = readable(own, plain, &papers);
                let ratio = contrast(ink, color(papers[0].to_array()));
                assert!(ratio >= 3., "{ratio} at {step} from {old:?} to {new:?}");
            }
        }
    }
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
        let painter = ctx.layer_painter(LayerId::background());
        for frame in 1..1200 {
            bleed.paint(
                &painter,
                grid,
                &lines,
                Color32::BLACK,
                None,
                f64::from(frame) / 60.,
            );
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
        bleed.paint(&painter, &grid, &lines, Color32::BLACK, None, now);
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
            bleed.paint(
                &painter,
                grid,
                &lines,
                Color32::BLACK,
                None,
                f64::from(frame) / 60.,
            );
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
            assert_eq!(before.cells[cell].background, color);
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
        bleed.paint(&painter, &small, &lines, Color32::BLACK, None, 0.1);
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

#[test]
fn the_look_comes_from_the_editor() {
    with_grid(|_, grid| {
        for calm in [false, true] {
            let mut bleed = Bleed {
                calm,
                ..Default::default()
            };
            let spill = vec![Bleeding::Spill((3, 3))];
            let page = page(&["fn main() {}"]);
            bleed.start(spill, grid, &page, Color32::BLACK, 0.);
            let is_calm = |bleed: &Bleed| {
                let motion = bleed.motion.as_ref().unwrap();
                motion.blood.drying().is_some()
            };
            assert_eq!(is_calm(&bleed), calm);
            // Nobody asked for a visit, so it doesn't follow the setting.
            let visit = vec![Bleeding::Visit((3, 3))];
            bleed.start(visit, grid, &page, Color32::BLACK, 0.);
            assert!(is_calm(&bleed));
        }
    });
}

/// Paints the calm surface like `liquid.wgsl`, with sixteen pixels for each cell.
struct Pixels {
    size: (usize, usize),
    slow: Vec<f32>,
    clock: f32,
}

impl Pixels {
    /// The cells with a pixel that liquid covers now.
    fn covered(&mut self, blood: &Blood) -> Vec<bool> {
        let (width, height) = (self.size.0 * 4, self.size.1 * 4);
        let mut drops = vec![(0_f32, 0_f32); width * height];
        blood.drops(|drop| {
            for (index, (fast, slow)) in drops.iter_mut().enumerate() {
                let x = ((index % width) as f32 + 0.5) / 4. - drop.x;
                let y = ((index / width) as f32 + 0.5) / 2. - drop.y;
                let (px, py) = drop.path;
                let back = (-(x * px + y * py) / (px * px + py * py).max(1e-6)).clamp(0., 1.);
                let (x, y) = (x + px * back, y + py * back);
                let falloff = (1. - (x * x + y * y) / (drop.radius * drop.radius)).max(0.);
                let amount = drop.strength * falloff * falloff;
                *fast += 1.7 * drop.fast * amount;
                *slow += (1. - drop.fast) * amount;
            }
        });
        let elapsed = blood.clock() - self.clock;
        self.clock = blood.clock();
        let mut covered = vec![false; self.size.0 * self.size.1];
        for (index, (fast, slow)) in drops.into_iter().enumerate() {
            let deep = slow.min(Drying::FULL);
            let old = &mut self.slow[index];
            let time = if deep > *old {
                Drying::RISE
            } else {
                Drying::FALL
            };
            *old += (deep - *old) * (1. - (-elapsed / time).exp());
            let amount = (fast * (1. - smooth(0.1, 0.45, *old))).max(*old);
            let cell = index / width / 4 * self.size.0 + index % width / 4;
            covered[cell] |= amount > 0.46;
        }
        covered
    }
}

#[test]
fn no_calm_liquid_covers_a_word_that_is_not_on_top() {
    let size = (40, 14);
    let start = Instant::now();
    let solid: Vec<_> = (0..size.0 * size.1).map(|cell| cell % 5 != 4).collect();
    let letters = (4..34).map(|column| (column, 3, "x".to_string()));
    let mut cut = Blood::moments(size.0, size.1, 12, start).calm_with_round_drops();
    cut.add(Moment::Cut(letters.collect()), start);
    for blood in [
        Blood::spill(size.0, size.1, (8, 1), start).calm_with_round_drops(),
        Blood::spill(size.0, size.1, (20, 7), start).calm_with_round_drops(),
        Blood::drain(size.0, size.1, &solid, (8, 1), start).calm_with_round_drops(),
        cut,
    ] {
        let mut motion = Motion::new(blood, false, size, None, None);
        let mut pixels = Pixels {
            size,
            slow: vec![0.; size.0 * size.1 * 16],
            clock: 0.,
        };
        let (mut frame, mut checked) = (0, 0);
        while !motion
            .blood
            .is_over(start + Duration::from_millis(33) * frame)
        {
            let now = start + Duration::from_millis(33) * frame;
            motion.blood.advance(&solid, now, &mut motion.field);
            for (cell, covered) in pixels.covered(&motion.blood).into_iter().enumerate() {
                if covered {
                    let cover = motion.cover(cell % size.0, cell / size.0);
                    assert!(cover > 0.95, "frame {frame}, cell {cell}: {cover}");
                    checked += 1;
                }
            }
            frame += 1;
        }
        assert!(checked > 100, "{checked}");
    }
}
