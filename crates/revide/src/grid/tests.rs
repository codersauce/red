use super::*;
use red::{headless::StyledSpan, theme::Style};

#[test]
fn ink_and_advance_match_grapheme_layout_including_blank_padding() {
    let ascii: String = (b' '..=b'~').map(char::from).collect();
    for text in [
        "",
        "  a  b   ",
        &" ".repeat(613),
        &ascii,
        "a\u{301} 東  ",
        "a\t\r\nb",
        "🏳️‍🌈 z",
    ] {
        let mut reference = Vec::new();
        let mut col = 0;
        for g in text.graphemes(true) {
            let width = display_width(g);
            if g != " " && width > 0 {
                reference.push((col, width, g.to_owned()));
            }
            col += width;
        }
        let mut actual = Vec::new();
        let advance = visit_glyphs(text, |x, w, g| actual.push((x, w, g.to_owned())));
        assert_eq!(actual, reference, "{text:?}");
        assert_eq!(advance, col, "{text:?}");
    }
}

#[test]
fn repeated_ascii_skips_layout_only_for_the_same_face_and_color() {
    let ctx = Context::default();
    ctx.begin_pass(Default::default());
    let painter = ctx.layer_painter(LayerId::background());
    let mut layer = GlyphLayer {
        symbols: Mesh::default(),
        covered: Rect::NOTHING,
        ascii: &mut [const { None }; 128],
    };
    let mut layouts = 0;
    let mut draw = |text: &str, bold, italic, color| {
        let style = Style {
            bold,
            italic,
            ..Default::default()
        };
        layer.galley(text, &style, color, || {
            layouts += 1;
            painter.layout_no_wrap(text.into(), FontId::monospace(16.), color)
        })
    };
    draw("a", false, false, Color32::RED);
    draw("b", false, false, Color32::RED);
    draw("a", false, false, Color32::RED);
    draw("a", true, false, Color32::RED);
    draw("a", true, true, Color32::RED);
    let blue = draw("a", true, true, Color32::BLUE);
    assert_eq!(blue.job.sections[0].format.color, Color32::BLUE);
    for text in ["a\u{301}", "東"] {
        for _ in 0..2 {
            assert_eq!(draw(text, true, true, Color32::BLUE).text(), text);
        }
    }
    draw("a", true, true, Color32::BLUE);
    assert_eq!(layouts, 9, "five ASCII layouts and four Unicode clusters");
    let _ = ctx.end_pass();
}

#[test]
fn cached_ink_matches_individual_layout_at_fractional_scale() {
    let ctx = Context::default();
    let render = |cache: &mut [Option<CachedGlyph>]| {
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.25);
        ctx.begin_pass(input);
        let grid = Grid::new(&ctx, Rect::from_min_size(Pos2::ZERO, vec2(300., 200.)), 16.);
        let painter = ctx.layer_painter(LayerId::background());
        let mut layer = GlyphLayer {
            symbols: Mesh::default(),
            covered: Rect::NOTHING,
            ascii: cache,
        };
        for (row, (bold, italic)) in [(false, false), (false, true), (true, true), (true, false)]
            .into_iter()
            .enumerate()
        {
            for (col, g) in ["a", "b", "a", "a", "a", "a\u{301}", "東", "a"]
                .into_iter()
                .enumerate()
            {
                let style = Style {
                    bold,
                    italic,
                    fg: Some(Color::Rgb {
                        r: if col < 3 { 255 } else { 0 },
                        g: 96,
                        b: 136,
                    }),
                    ..Default::default()
                };
                grid.draw_glyph(
                    &painter,
                    &mut layer,
                    grid.cell_rect(col, row, display_width(g), -0.25),
                    g,
                    &style,
                    1.,
                );
            }
        }
        ctx.end_pass().shapes
    };
    let reference = render(&mut []);
    assert!(!reference.is_empty());
    assert_eq!(reference, render(&mut [const { None }; 128]));
}

#[test]
fn retained_rows_match_fresh_paints_across_text_and_layout_changes() {
    let mut cache = RetainedInk::default();
    let ctx = Context::default();
    for (text, red, scale, size, shift, dy) in [
        ("a e\u{301} 東", 80, 1., 16., 0., 0.),
        ("a e\u{301} 東", 80, 1., 16., 0., 0.),
        ("a e\u{301} 東", 90, 1., 16., 0., 0.),
        ("new", 90, 1., 16., 0., 0.),
        ("new", 90, 1.25, 16., 0., 0.),
        ("new", 90, 1.25, 18., 0., 0.),
        ("new", 90, 1.25, 18., 5., 0.),
        ("new", 90, 1.25, 18., 5., 0.5),
        ("█┃", 90, 1.25, 18., 5., 0.),
        ("█┃", 90, 1.25, 18., 5., 0.),
    ] {
        let line = LinePatch {
            row: 1,
            text: text.into(),
            spans: vec![StyledSpan {
                text: text.into(),
                style: Style {
                    bold: true,
                    italic: true,
                    underline: true,
                    fg: Some(Color::Rgb {
                        r: red,
                        g: 60,
                        b: 70,
                    }),
                    ..Default::default()
                },
            }],
        };
        let draw = |retained: Option<&mut RetainedInk>| {
            let mut input = RawInput::default();
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            ctx.begin_pass(input);
            let grid = Grid::new(
                &ctx,
                Rect::from_min_size(pos2(shift, 0.), vec2(300., 200.)),
                size,
            );
            let p = ctx.layer_painter(LayerId::background());
            grid.paint_lines_behind(
                &p,
                std::iter::once((&line, dy)),
                Rect::NOTHING,
                None,
                retained,
            );
            ctx.end_pass().shapes
        };
        let actual = draw(Some(&mut cache));
        assert_eq!(actual, draw(None), "{text} at {scale}×");
    }
}

fn symbol(ch: char, width: f32, height: f32) -> Mesh {
    let mut mesh = Mesh::default();
    let bounds = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
    assert!(box_drawing::draw(
        &mut mesh,
        ch.encode_utf8(&mut [0; 4]),
        bounds,
        1.,
        Color32::WHITE
    ));
    mesh
}

#[test]
fn all_supported_symbols_stay_inside_their_cells() {
    for (w, h) in [(4., 9.), (15., 34.), (19., 43.), (29., 68.)] {
        for ch in ('─'..='▟').chain('\u{e0b0}'..='\u{e0b3}') {
            let mesh = symbol(ch, w, h);
            assert!(!mesh.is_empty() && mesh.is_valid(), "{ch}");
            let bounds = Rect::from_min_size(Pos2::ZERO, vec2(w, h)).expand(0.001);
            assert!(
                mesh.vertices.iter().all(|v| bounds.contains(v.pos)),
                "{ch} at {w}×{h}"
            );
        }
    }
    for text in ["a", "東", "", "▀\u{301}", "👋"] {
        assert!(!box_drawing::draw(
            &mut Mesh::default(),
            text,
            Rect::EVERYTHING,
            1.,
            Color32::WHITE
        ));
    }
}

#[test]
fn complementary_blocks_share_the_same_odd_pixel_edge() {
    let bounds = |c| symbol(c, 15., 33.).calc_bounds();
    assert_eq!(bounds('▀'), Rect::from_min_max(Pos2::ZERO, pos2(15., 17.)));
    assert_eq!(
        bounds('▄'),
        Rect::from_min_max(pos2(0., 17.), pos2(15., 33.))
    );
    assert_eq!(bounds('▌').right(), bounds('▐').left());
    assert_eq!(bounds('▚'), bounds('█'));
    for (ch, coverage) in [('░', 0.25), ('▒', 0.5), ('▓', 0.75)] {
        let mesh = symbol(ch, 15., 33.);
        assert!(mesh
            .vertices
            .iter()
            .all(|v| v.color == Color32::WHITE.gamma_multiply(coverage)));
    }
}

fn draw(scale: f32, dy: f32, enabled: bool) -> (Grid, Vec<Shape>) {
    let ctx = Context::default();
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(scale);
    ctx.begin_pass(input);
    let mut grid = Grid::new(&ctx, Rect::from_min_size(Pos2::ZERO, vec2(401., 204.)), 24.);
    grid.box_drawing = enabled;
    let painter = ctx.layer_painter(LayerId::background());
    grid.paint_lines(
        &painter,
        crate::benchmark::prompt_rows(0)
            .iter()
            .map(|line| (line, dy)),
    );
    (
        grid,
        ctx.end_pass().shapes.into_iter().map(|s| s.shape).collect(),
    )
}

#[test]
fn prompt_caps_and_rails_touch_across_spans_and_fractional_scroll() {
    for scale in [1., 1.25, 1.5, 2.] {
        for dy in [0., 0.25, -0.75, 3.33] {
            let (grid, shapes) = draw(scale, dy, true);
            let meshes: Vec<_> = shapes
                .iter()
                .filter_map(|s| match s {
                    Shape::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .collect();
            assert_eq!(meshes.len(), 1);
            let mesh = meshes[0];
            let edge = Color32::from_rgb(48, 95, 152);
            let fill = Color32::from_rgb(222, 223, 227);
            assert!(mesh
                .vertices
                .iter()
                .all(|v| v.color == edge || v.color == fill));
            let mut rects = Vec::new();
            for vertices in mesh.vertices.as_chunks::<4>().0 {
                let mut rect = Rect::NOTHING;
                for v in vertices {
                    let pt = v.pos.to_vec2() * scale;
                    assert!((pt - pt.round()).length() < 0.001);
                    rect.extend_with(pt.round().to_pos2());
                }
                rects.push(rect);
            }
            let x = |col| (grid.pos(col, 0).x * scale).round();
            let y = |row| ((grid.pos(0, row).y + dy) * scale).round();
            let half = |row| y(row) + ((y(row + 1) - y(row)) / 2.).round();
            let filled = |x, y| rects.iter().any(|rect| rect.contains(pos2(x, y)));
            for col in x(1) as i32..x(5) as i32 {
                for row in half(0) as i32..half(2) as i32 {
                    assert_eq!(
                        filled(col as f32 + 0.5, row as f32 + 0.5),
                        row < y(1) as i32 || row >= y(2) as i32,
                        "{scale}× offset {dy} pixel {col},{row}"
                    );
                }
            }
            for col in [0, 5] {
                let mid = (x(col) + x(col + 1)) * 0.5;
                for row in half(0) as i32..half(2) as i32 {
                    assert!(
                        filled(mid, row as f32 + 0.5),
                        "broken rail at {scale}× offset {dy} row {row}"
                    );
                }
            }
        }
    }
}

#[test]
fn disabling_geometry_keeps_font_glyphs_and_hit_targets() {
    let (on, enabled) = draw(1.25, 0., true);
    let (off, disabled) = draw(1.25, 0., false);
    assert_eq!((on.size, on.rect, on.cell), (off.size, off.rect, off.cell));
    assert!(!enabled.iter().any(|s| matches!(s, Shape::Text(_))));
    assert!(!disabled.iter().any(|s| matches!(s, Shape::Mesh(_))));
    assert!(disabled
        .iter()
        .any(|s| matches!(s,Shape::Text(t) if t.galley.text()=="▄")));
}

#[test]
fn covered_cell_keeps_overhanging_ink_and_crossing_backgrounds() {
    let ctx = Context::default();
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(1.25);
    ctx.begin_pass(input);
    let mut grid = Grid::new(&ctx, Rect::from_min_size(Pos2::ZERO, vec2(300., 200.)), 24.);
    // Force italic ink wider than a cell independently of system fonts.
    grid.cell.x = 2.;
    let painter = ctx.layer_painter(LayerId::background());
    let span = |text: &str| StyledSpan {
        text: text.into(),
        style: Style {
            bg: Some(Color::Rgb { r: 1, g: 2, b: 3 }),
            bold: true,
            italic: true,
            ..Default::default()
        },
    };
    let line = LinePatch {
        row: 1,
        text: "    W    ".into(),
        spans: vec![span("    "), span("W"), span("    ")],
    };
    let cell = grid.cell_rect(4, line.row, 1, 0.);
    let covered = cell.expand(2.);
    grid.paint_lines_behind(&painter, std::iter::once((&line, 0.)), covered, None, None);
    let output = ctx.end_pass();
    let mut backgrounds = Vec::new();
    let mut ink = Vec::new();
    for shape in output.shapes {
        match shape.shape {
            Shape::Rect(fill) => backgrounds.push(fill.rect),
            Shape::Text(text) => ink.push(text.visual_bounding_rect()),
            _ => {}
        }
    }
    assert_eq!(
        backgrounds,
        [grid.cell_rect(0, 1, 4, 0.), grid.cell_rect(5, 1, 4, 0.)]
    );
    assert_eq!(ink.len(), 2, "both synthetic bold glyphs must survive");
    assert!(ink.iter().all(|bounds| !covered.contains_rect(*bounds)));
}

#[test]
fn half_pixel_origins_keep_the_same_line_weight_across_a_long_row() {
    let ctx = Context::default();
    ctx.begin_pass(Default::default());
    let painter = ctx.layer_painter(LayerId::background());
    let mut grid = Grid::new(
        &ctx,
        Rect::from_min_size(Pos2::ZERO, vec2(1024., 160.)),
        24.,
    );
    grid.rect.min = pos2(10., 0.);
    grid.cell = vec2(15.2, 34.);
    grid.scale = 1.25;
    let row = LinePatch {
        row: 0,
        text: "─".repeat(63),
        spans: vec![StyledSpan {
            text: "─".repeat(63),
            style: Style::default(),
        }],
    };
    grid.paint_lines(&painter, [(&row, 5.37)].into_iter());
    let output = ctx.end_pass();
    let mesh = output
        .shapes
        .iter()
        .find_map(|s| {
            if let Shape::Mesh(m) = &s.shape {
                Some(m)
            } else {
                None
            }
        })
        .unwrap();
    let mut ys: Vec<i32> = mesh
        .vertices
        .iter()
        .map(|v| (v.pos.y * grid.scale).round() as i32)
        .collect();
    ys.sort_unstable();
    ys.dedup();
    assert_eq!(
        ys.len(),
        2,
        "a horizontal line must have one top and one bottom, found {ys:?}"
    );
}
