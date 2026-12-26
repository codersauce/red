//! Expose the same visible grid as text runs, with real grapheme positions.
//! AccessKit requests this tree on demand. Nothing is copied when it is off.
use crate::grid::Grid;
use eframe::egui::{accesskit as ax, Context, Id, Rect};
use red::{editor::native::Presentation, headless::LinePatch, unicode_utils::display_width};
use unicode_segmentation::UnicodeSegmentation;

fn bounds(rect: Rect, scale: f32) -> ax::Rect {
    ax::Rect {
        x0: (rect.left() * scale).into(),
        y0: (rect.top() * scale).into(),
        x1: (rect.right() * scale).into(),
        y1: (rect.bottom() * scale).into(),
    }
}

fn run(id: Id, row: usize) -> Id {
    id.with(row)
}

fn position(
    id: Id,
    lines: &[Option<LinePatch>],
    (x, y): (usize, usize),
) -> Option<ax::TextPosition> {
    let text = lines.get(y)?.as_ref()?.text.trim_end();
    let index = text
        .graphemes(true)
        .scan(0, |col, g| {
            *col += display_width(g).max(1);
            Some(*col)
        })
        .take_while(|col| *col <= x)
        .count();
    Some(ax::TextPosition {
        node: run(id, y).value().into(),
        character_index: index,
    })
}

fn selection(
    id: Id,
    lines: &[Option<LinePatch>],
    scene: &Presentation,
) -> Option<ax::TextSelection> {
    let cursor = scene.caret.as_ref()?.position;
    let mut focus = position(id, lines, cursor)?;
    let mut anchor = focus;
    if let Some((first, last)) = scene.selection {
        anchor = position(id, lines, (first.x, first.y))?;
        focus = position(id, lines, (last.x + 1, last.y))?;
        if cursor == (first.x, first.y) {
            std::mem::swap(&mut anchor, &mut focus);
        }
    }
    Some(ax::TextSelection { anchor, focus })
}

fn text_run(node: &mut ax::Node, text: &str, newline: bool, advance: f32) {
    let mut value = text.trim_end().to_string();
    if newline {
        value.push('\n');
    }
    let mut lengths = Vec::new();
    let mut positions = Vec::new();
    let mut widths = Vec::new();
    let mut words = Vec::new();
    let mut column = 0;
    let mut word = 0u8;
    let mut space = false;
    for cluster in value.graphemes(true) {
        let whitespace = cluster.trim().is_empty();
        if word == u8::MAX || (space && !whitespace) {
            words.push(word);
            word = 0;
        }
        // AccessKit stores a cluster's UTF-8 length in a byte. Collapse
        // pathological combining runs to one replacement on this surface.
        let Ok(bytes) = u8::try_from(cluster.len()) else {
            let safe = value
                .graphemes(true)
                .map(|g| if g.len() > 255 { "�" } else { g })
                .collect::<String>();
            return text_run(node, &safe, newline, advance);
        };
        let cells = if cluster == "\n" {
            0
        } else {
            display_width(cluster).max(1)
        };
        lengths.push(bytes);
        positions.push(column as f32 * advance);
        widths.push(cells as f32 * advance);
        column += cells;
        word += 1;
        space = whitespace;
    }
    if word > 0 {
        words.push(word);
    }
    node.set_role(ax::Role::TextRun);
    node.set_value(value);
    node.set_character_lengths(lengths);
    node.set_character_positions(positions);
    node.set_character_widths(widths);
    node.set_word_lengths(words);
    node.set_text_direction(ax::TextDirection::LeftToRight);
}

pub fn document_id() -> Id {
    Id::new("revide-document")
}

// AccessKit still receives a full tree each pass. Reuse the grapheme, word
// and cell measurements for unchanged text. Bounds and selection stay live.
#[derive(Default)]
pub(crate) struct Runs {
    advance: f32,
    rows: Vec<Option<(String, ax::Node)>>,
}

impl Runs {
    fn prepare(&mut self, height: usize, advance: f32) {
        if self.advance != advance || self.rows.len() != height {
            // The final row is the only one without a newline.
            self.advance = advance;
            self.rows.clear();
            self.rows.resize_with(height, || None);
        }
    }

    fn populate(&mut self, row: usize, text: &str, node: &mut ax::Node) {
        let newline = row + 1 < self.rows.len();
        let Some(cached) = self.rows.get_mut(row) else {
            return text_run(node, text, newline, self.advance);
        };
        if let Some((source, run)) = cached {
            if source == text {
                node.clone_from(run);
                return;
            }
        }
        text_run(node, text, newline, self.advance);
        *cached = Some((text.to_string(), node.clone()));
    }
}

pub fn update(
    ctx: &Context,
    grid: &Grid,
    lines: &[Option<LinePatch>],
    scene: &Presentation,
    runs: &mut Runs,
) {
    let id = document_id();
    let scale = ctx.pixels_per_point();
    if ctx
        .accesskit_node_builder(id, |node| {
            node.set_role(ax::Role::MultilineTextInput);
            node.set_label(scene.focus_label.clone());
            node.set_bounds(bounds(grid.rect, scale));
            if let Some(range) = selection(id, lines, scene) {
                node.set_text_selection(range);
            }
        })
        .is_none()
    {
        return;
    }
    // This custom node does not allocate an egui widget. Register it on
    // every pass so egui doesn't discard its focus as a disappeared widget.
    ctx.check_for_id_clash(id, grid.rect, "Revide document");
    if ctx.input(|i| i.focused) {
        ctx.memory_mut(|m| {
            if m.focused().is_none() {
                m.request_focus(id);
            }
        });
    }
    runs.prepare(lines.len(), grid.cell.x * scale);
    ctx.with_accessibility_parent(id, || {
        for line in lines.iter().flatten() {
            let rect = Rect::from_min_size(
                grid.pos(0, line.row),
                eframe::egui::vec2(grid.rect.width(), grid.cell.y),
            );
            ctx.accesskit_node_builder(run(id, line.row), |node| {
                runs.populate(line.row, &line.text, node);
                node.set_bounds(bounds(rect, scale));
            });
        }
    });
}

#[test]
fn repeated_runs_track_text_scale_and_the_final_newline() {
    let mut runs = Runs::default();
    for (height, advance, text) in [
        (2, 8., "東京"),
        (2, 8., "東京"),
        (2, 8., "e\u{301}東"),
        (2, 10., "e\u{301}東"),
        (1, 10., "e\u{301}東"),
    ] {
        runs.prepare(height, advance);
        let mut actual = ax::Node::default();
        let mut expected = ax::Node::default();
        runs.populate(0, text, &mut actual);
        text_run(&mut expected, text, height > 1, advance);
        assert_eq!(actual, expected);
    }
}

#[test]
fn wide_cells_and_combining_marks_use_the_same_cursor_stops() {
    let mut node = ax::Node::new(ax::Role::TextRun);
    text_run(&mut node, "e\u{301} 東京  ", true, 8.);
    assert_eq!(node.character_lengths(), [3, 1, 3, 3, 1]);
    assert_eq!(node.character_widths().unwrap(), [8., 8., 16., 16., 0.]);
    assert_eq!(node.character_positions().unwrap(), [0., 8., 16., 32., 48.]);
    let lines = [Some(LinePatch {
        row: 0,
        text: "e\u{301} 東京".into(),
        spans: vec![],
    })];
    assert_eq!(
        position(Id::new("a"), &lines, (4, 0))
            .unwrap()
            .character_index,
        3
    );
}

#[test]
fn long_words_keep_accesskit_byte_counts_consistent() {
    let mut node = ax::Node::new(ax::Role::TextRun);
    text_run(
        &mut node,
        &("a".repeat(1024) + &"\u{301}".repeat(300)),
        false,
        8.,
    );
    assert_eq!(
        node.character_lengths()
            .iter()
            .map(|n| usize::from(*n))
            .sum::<usize>(),
        node.value().unwrap().len()
    );
    assert_eq!(
        node.word_lengths()
            .iter()
            .map(|n| usize::from(*n))
            .sum::<usize>(),
        node.character_lengths().len()
    );
}

#[test]
fn assistive_technology_sees_the_active_grapheme_selection() {
    use red::{editor::native::Caret, window::Point};
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.begin_pass(Default::default());
    let grid = Grid::new(
        &ctx,
        Rect::from_min_size(eframe::egui::Pos2::ZERO, eframe::egui::vec2(480., 320.)),
        16.,
    );
    let lines = [Some(LinePatch {
        row: 0,
        text: "a東京z".into(),
        spans: vec![],
    })];
    let scene = Presentation {
        title: "demo".into(),
        focus_label: "demo — Visual mode".into(),
        background: None,
        images: vec![],
        bleeds_in: None,
        calm_blood: false,
        viewport: None,
        grid_size: (5, 1),
        wheel_lines: 3,
        selection: Some((Point::new(1, 0), Point::new(4, 0))),
        caret: Some(Caret {
            position: (3, 0),
            text: "京".into(),
            style: Default::default(),
            cell_style: None,
            mode: red::editing::Mode::Visual,
            shape: Default::default(),
            navigation: None,
        }),
    };
    let mut runs = Runs::default();
    update(&ctx, &grid, &lines, &scene, &mut runs);
    let output = ctx.end_pass().platform_output.accesskit_update.unwrap();
    let (_, node) = output
        .nodes
        .iter()
        .find(|(id, _)| *id == output.focus)
        .unwrap();
    assert_eq!(node.role(), ax::Role::MultilineTextInput);
    assert_eq!(node.label(), Some("demo — Visual mode"));
    let range = node.text_selection().unwrap();
    assert_eq!(range.anchor.character_index, 1);
    assert_eq!(range.focus.character_index, 3);
    assert!(node.children().contains(&range.anchor.node));

    // Consecutive passes should continue to expose focus on the same editor.
    for _ in 0..3 {
        ctx.begin_pass(Default::default());
        update(&ctx, &grid, &lines, &scene, &mut runs);
        let next = ctx.end_pass().platform_output.accesskit_update.unwrap();
        assert_eq!(next.focus, output.focus);
        assert_eq!(ctx.memory(|m| m.focused()), Some(document_id()));
    }
}
