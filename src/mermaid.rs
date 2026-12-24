//! Mermaid source drawn as terminal text, for Markdown files and conversations.
//!
//! [`Source`] checks the size of a diagram and [`Source::text`] draws it, so that
//! another kind of drawing can start from the same checked source.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use merman::{
    ascii::{
        AsciiGraphPresentation, AsciiLayoutProfile, AsciiOutput, AsciiOutputOutcome,
        AsciiRenderOptions, AsciiViewportPolicy, OverflowPolicy,
    },
    AsciiRequest, OperationControl, RenderOutput, RenderRequest, Renderer,
};

use crate::unicode_utils::display_width;

// Diagrams are laid out on the UI thread. Larger ones stay as source.
const MAX_BYTES: usize = 8192;
const MAX_LINES: usize = 128;
/// The most diagrams that one document or message draws.
pub(crate) const MAX_DIAGRAMS: usize = 64;
const MIN_WIDTH: usize = 4;
const OUT_OF_TIME: &str = "drawing takes too long";
/// What one [`Budget`] allows. Common diagrams take a few milliseconds, and merman's own
/// limits stop the largest ones after roughly 60 ms.
const LAYOUT_TIME: Duration = if cfg!(test) {
    Duration::from_secs(20) // Debug builds on a busy machine must draw the same.
} else {
    Duration::from_millis(200)
};
/// More than a long conversation holds. With fewer, each change to a streaming reply
/// could lay out every diagram again.
const CACHE_ENTRIES: usize = 512;

/// Whether a view draws diagrams, and with which characters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MermaidDrawing {
    #[default]
    Off,
    Unicode,
    Ascii,
}

/// Mermaid source that is small enough to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source(Arc<str>);

/// Rows that fit the requested width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextDiagram {
    pub lines: Vec<String>,
    /// The diagram is wider than the window, so the rows list its contents.
    pub listed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Label,
    Border,
    Arrow,
}

/// The time that one layout of a whole document or conversation may spend on drawing.
/// Diagrams from the cache are free. What no longer fits stays as source, and the next
/// layout continues there.
#[derive(Debug)]
pub(crate) struct Budget(Cell<Duration>);

impl Default for Budget {
    fn default() -> Self {
        Self(Cell::new(LAYOUT_TIME))
    }
}

struct Cached {
    source: Arc<str>,
    width: usize,
    ascii: bool,
    result: Result<Arc<TextDiagram>, String>,
}

thread_local! {
    // A streaming reply renders the whole conversation again for each change.
    static CACHE: RefCell<VecDeque<Cached>> = const { RefCell::new(VecDeque::new()) };
}

/// Whether the info string of a code fence names Mermaid.
pub(crate) fn is_mermaid(info: &str) -> bool {
    info.split([',', ' ', '\t']).next() == Some("mermaid")
}

impl Source {
    /// Returns `None` for source that is too large to draw.
    pub(crate) fn new(body: &str) -> Option<Self> {
        (body.len() <= MAX_BYTES && body.lines().count() <= MAX_LINES).then(|| Self(body.into()))
    }

    /// Draws the diagram, or says in one line why it can't.
    pub(crate) fn text(
        &self,
        width: usize,
        ascii: bool,
        budget: &Budget,
    ) -> Result<Arc<TextDiagram>, String> {
        CACHE.with_borrow_mut(|cache| {
            if let Some(index) = cache.iter().position(|entry| {
                entry.width == width && entry.ascii == ascii && entry.source == self.0
            }) {
                let entry = cache.remove(index).expect("found above");
                let result = entry.result.clone();
                cache.push_back(entry);
                return result;
            }
            let limit = budget.0.get();
            if limit.is_zero() {
                return Err(OUT_OF_TIME.into());
            }
            let started = Instant::now();
            let mut result = draw(&self.0, width, ascii, limit).map(Arc::new);
            let left = limit.saturating_sub(started.elapsed());
            budget.0.set(left);
            if left.is_zero() && result.is_err() {
                result = Err(OUT_OF_TIME.into());
                // Only a diagram that had all the time is too slow by itself.
                if limit < LAYOUT_TIME {
                    return result;
                }
            }
            if cache.len() == CACHE_ENTRIES {
                cache.pop_front();
            }
            cache.push_back(Cached {
                source: Arc::clone(&self.0),
                width,
                ascii,
                result: result.clone(),
            });
            result
        })
    }
}

fn draw(body: &str, width: usize, ascii: bool, limit: Duration) -> Result<TextDiagram, String> {
    if body.trim().is_empty() {
        return Err("empty diagram".into());
    }
    if width < MIN_WIDTH {
        return Err("window is too narrow".into());
    }
    let control = OperationControl::new().with_deadline(limit);
    let mut output = layout(body, width, ascii, &control)?;
    if output.outcome == AsciiOutputOutcome::Fallback {
        // Top-down often fits where left-to-right doesn't.
        if let Some(vertical) = vertical_flowchart(body) {
            if let Ok(narrower) = layout(&vertical, width, ascii, &control) {
                if narrower.outcome == AsciiOutputOutcome::Primary {
                    output = narrower;
                }
            }
        }
    }
    let listed = output.outcome == AsciiOutputOutcome::Fallback;
    let mut lines: Vec<String> = output
        .text
        .lines()
        // The list starts with merman's own name for the kind of diagram.
        .skip_while(|line| listed && line.starts_with("family: "))
        .map(|line| printable(line.trim_end()))
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.is_empty() {
        return Err("empty diagram".into());
    }
    if lines.iter().any(|line| display_width(line) > width) {
        return Err("window is too narrow".into());
    }
    Ok(TextDiagram { lines, listed })
}

fn layout(
    body: &str,
    width: usize,
    ascii: bool,
    control: &OperationControl,
) -> Result<AsciiOutput, String> {
    let mut options = if ascii {
        AsciiRenderOptions::ascii()
    } else {
        AsciiRenderOptions::unicode()
    };
    // Other kinds of diagram reject these two options.
    match keyword(body) {
        "flowchart" | "graph" => {
            options = options
                .with_layout_profile(AsciiLayoutProfile::Auto)
                .with_graph_presentation(AsciiGraphPresentation::Adaptive);
        }
        "sequenceDiagram" => options = options.with_layout_profile(AsciiLayoutProfile::Auto),
        "stateDiagram" | "stateDiagram-v2" => {
            options = options.with_graph_presentation(AsciiGraphPresentation::Adaptive);
        }
        _ => {}
    }
    let request = AsciiRequest {
        options,
        viewport: AsciiViewportPolicy::with_max_width(width).overflow(OverflowPolicy::Fallback),
        ..AsciiRequest::default()
    };
    match Renderer::new().render(RenderRequest::ascii(body, control.clone(), request)) {
        Ok(RenderOutput::Ascii(Some(output))) => Ok(output),
        Ok(_) => Err("unknown diagram type".into()),
        Err(error) => Err(printable(
            error
                .to_string()
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("unsupported diagram"),
        )),
    }
}

/// merman already writes control characters in labels as visible escapes. This keeps
/// them away from the terminal even if one gets through, for example in an error.
fn printable(text: &str) -> String {
    text.chars()
        .map(|ch| {
            let hidden = ch.is_control()
                || matches!(ch, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if hidden {
                char::REPLACEMENT_CHARACTER
            } else {
                ch
            }
        })
        .collect()
}

/// The word that names the kind of diagram, after comments and front matter.
fn keyword(body: &str) -> &str {
    header(body)
        .and_then(|(_, line)| line.split([' ', '\t', ';']).next())
        .unwrap_or("")
}

/// The line that starts the diagram, and its byte offset without the indent.
fn header(body: &str) -> Option<(usize, &str)> {
    let mut offset = 0;
    let mut front_matter = false;
    let mut first = true;
    for line in body.split_inclusive('\n') {
        let start = offset + line.len() - line.trim_start().len();
        offset += line.len();
        let line = line.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        if line == "---" && (first || front_matter) {
            front_matter = first;
            first = false;
            continue;
        }
        first = false;
        if !front_matter {
            return Some((start, line));
        }
    }
    None
}

/// The same flowchart from top to bottom, if it runs from left to right.
fn vertical_flowchart(body: &str) -> Option<String> {
    let (start, line) = header(body)?;
    let rest = line
        .strip_prefix("flowchart")
        .or_else(|| line.strip_prefix("graph"))?;
    let direction = rest.trim_start();
    if direction.len() == rest.len() || !["LR", "RL"].iter().any(|d| direction.starts_with(d)) {
        return None;
    }
    if direction[2..].starts_with(|ch: char| ch.is_alphanumeric()) {
        return None;
    }
    let at = start + line.len() - direction.len();
    Some(format!("{}TD{}", &body[..at], &body[at + 2..]))
}

/// Splits a row into labels, lines and arrows, so that each can have its own color.
pub(crate) fn parts(line: &str, ascii: bool) -> Vec<(Part, &str)> {
    let mut parts: Vec<(Part, &str)> = Vec::new();
    let mut start = 0;
    for (index, ch) in line.char_indices() {
        let part = part(ch, ascii);
        let end = index + ch.len_utf8();
        match parts.last_mut() {
            Some((last, text)) if *last == part => *text = &line[start..end],
            _ => {
                start = index;
                parts.push((part, &line[start..end]));
            }
        }
    }
    parts
}

fn part(ch: char, ascii: bool) -> Part {
    match ch {
        '\u{2500}'..='\u{259f}' => Part::Border,
        '+' | '|' | '-' if ascii => Part::Border,
        '\u{2190}'..='\u{21ff}' | '\u{25b2}'..='\u{25c5}' => Part::Arrow,
        _ => Part::Label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(body: &str, width: usize) -> Result<Arc<TextDiagram>, String> {
        Source::new(body)
            .unwrap()
            .text(width, false, &Budget::default())
    }

    fn drawn(body: &str, width: usize) -> String {
        let diagram = text(body, width).unwrap();
        for line in &diagram.lines {
            assert!(display_width(line) <= width, "{line}");
        }
        assert!(!diagram.listed, "{:?}", diagram.lines);
        diagram.lines.join("\n")
    }

    #[test]
    fn every_common_kind_of_diagram_is_drawn() {
        for (body, label) in [
            ("flowchart TD\nA[Start]-->B[End]", "Start"),
            ("sequenceDiagram\nAlice->>Bob: Hello", "Hello"),
            (
                "classDiagram\nAnimal <|-- Duck\nAnimal : +int age",
                "+int age",
            ),
            ("stateDiagram-v2\n[*] --> Still", "Still"),
            ("erDiagram\nCUSTOMER ||--o{ ORDER : places", "places"),
            (
                "gantt\ndateFormat YYYY-MM-DD\nCode :a1, 2026-01-01, 10d",
                "Code",
            ),
            ("gitGraph\ncommit\nbranch dev\ncommit", "dev"),
            ("mindmap\n  root\n    Editor", "Editor"),
            ("pie\n\"Dogs\" : 40\n\"Cats\" : 60", "40%"),
            ("timeline\n2024 : First", "First"),
            ("xychart-beta\nx-axis [jan, feb]\nbar [30, 60]", "feb"),
            ("journey\nsection Work\nReview: 5: Me", "Review"),
            ("block-beta\ncolumns 2\nLeft Right", "Right"),
            ("C4Context\nPerson(u, \"Writer\")", "Writer"),
            ("architecture-beta\nservice db(database)[Store]", "Store"),
        ] {
            let drawn = drawn(body, 80);
            assert!(drawn.contains(label), "{drawn}");
        }
    }

    #[test]
    fn a_kind_of_diagram_that_is_not_built_in_says_so() {
        let message = text("kanban\nTodo\n  task[Write]", 80).unwrap_err();
        assert!(message.contains("kanban"), "{message}");
    }

    #[test]
    fn a_wide_flowchart_turns_before_it_becomes_a_list() {
        let body = "%% flow\nflowchart LR\n  A[AlphaStart] --> B[BetaMiddle] --> C[GammaEnd]\n";
        assert_eq!(drawn(body, 80).lines().count(), 3);
        assert!(drawn(body, 20).lines().count() > 3);
        let list = text(body, 12).unwrap();
        assert!(list.listed);
        assert!(!list.lines[0].contains("family"), "{:?}", list.lines);
    }

    #[test]
    fn only_a_left_to_right_flowchart_is_turned() {
        for (body, vertical) in [
            ("graph LR;A-->B", Some("graph TD;A-->B")),
            (
                "---\ntitle: LR\n---\nflowchart  RL\nA-->B",
                Some("---\ntitle: LR\n---\nflowchart  TD\nA-->B"),
            ),
            ("flowchart TD\nLR-->B", None),
            ("flowchart LRx\nA-->B", None),
            ("sequenceDiagram\nLR->>B: x", None),
        ] {
            assert_eq!(vertical_flowchart(body).as_deref(), vertical, "{body}");
        }
    }

    #[test]
    fn wide_characters_keep_the_frames_aligned() {
        let drawn = drawn("flowchart TD\nA[開始 🚀] --> B[👩‍💻 Code]", 40);
        let widths: Vec<_> = drawn
            .lines()
            .filter(|line| line.contains('│') && line.contains("開始") || line.contains('┌'))
            .take(2)
            .map(display_width)
            .collect();
        assert_eq!(widths[0], widths[1], "{drawn}");
        assert!(drawn.contains("👩‍💻 Code"), "{drawn}");
    }

    #[test]
    fn control_characters_never_reach_the_rows() {
        for body in [
            "flowchart TD\nA[\"a\x1b[31mred\x07\"] --> B[\"\u{202e}bidi \u{9b}2J\"]",
            "flowchart TD\nA[\"#27;[31mred #7;\"] --> B[\"&#27;[2J x\"]",
            "sequenceDiagram\nA->>B: \x1b]52;c;eA==\x07",
            "pie\n\"\x1b[2J\" : 1",
            "\x1b[31mnonsense",
        ] {
            for width in [80, 12] {
                let shown = match text(body, width) {
                    Ok(diagram) => diagram.lines.join(""),
                    Err(message) => message,
                };
                assert!(
                    !shown.chars().any(|ch| ch.is_control() || ch == '\u{202e}'),
                    "{shown:?}"
                );
            }
        }
    }

    #[test]
    fn large_or_tangled_diagrams_are_refused() {
        assert!(Source::new(&"A-->B\n".repeat(MAX_LINES + 1)).is_none());
        assert!(Source::new(&"x".repeat(MAX_BYTES + 1)).is_none());
        let mut tangled = "flowchart TD\n".to_string();
        for from in 0..11 {
            for to in 0..11 {
                if from != to {
                    tangled.push_str(&format!("n{from}-->n{to};"));
                }
            }
            tangled.push('\n');
        }
        assert!(text(&tangled, 100).is_err());
        assert!(text("not a diagram", 80).is_err());
        assert!(text("", 80).is_err());
        assert!(text("flowchart TD\nA-->B", 3).is_err());
    }

    #[test]
    fn a_diagram_is_laid_out_once_per_width() {
        let body = "flowchart TD\nCached-->Twice";
        let first = text(body, 40).unwrap();
        assert!(Arc::ptr_eq(&first, &text(body, 40).unwrap()));
        assert!(!Arc::ptr_eq(&first, &text(body, 41).unwrap()));
    }

    #[test]
    fn diagrams_share_one_time_budget_and_continue_in_the_next_layout() {
        let source = Source::new("flowchart TD\nBudget-->Spent").unwrap();
        let budget = Budget::default();
        source.text(40, false, &budget).unwrap();
        let left = budget.0.get();
        assert!(left < LAYOUT_TIME);
        source.text(40, false, &budget).unwrap();
        assert_eq!(budget.0.get(), left, "a cached diagram is free");

        for almost_nothing in [Duration::ZERO, Duration::from_nanos(1)] {
            let spent = Budget(Cell::new(almost_nothing));
            assert_eq!(source.text(41, false, &spent).unwrap_err(), OUT_OF_TIME);
            assert!(spent.0.get().is_zero());
            assert!(source.text(40, false, &spent).is_ok());
        }
        assert!(source.text(41, false, &Budget::default()).is_ok());
    }

    #[test]
    fn rows_split_into_labels_lines_and_arrows() {
        assert_eq!(
            parts("│ a-b ├─►", false),
            [
                (Part::Border, "│"),
                (Part::Label, " a-b "),
                (Part::Border, "├─"),
                (Part::Arrow, "►"),
            ]
        );
    }
}
