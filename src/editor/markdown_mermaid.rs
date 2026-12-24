//! Mermaid fences in Markdown files as blocks of screen rows.

use super::{BlockRole, BlockRow, BlockSpan, BlockSpec};
use crate::{
    mermaid::{self, Budget, Part, Source, TextDiagram, MAX_DIAGRAMS},
    unicode_utils::{display_width, truncate_display_width},
};

/// One fenced Mermaid region. `fence` is every source line, including the
/// opening and closing markers, used when the diagram cannot be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Region {
    pub fence: Vec<String>,
    pub source: Source,
}

pub(super) fn find_blocks(text: &str) -> Vec<BlockSpec> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

    let mut blocks = Vec::new();
    if !text.contains("mermaid") {
        return blocks;
    }

    // Only parse actual fenced code blocks. Marker runs inside a longer
    // fence, an indented example or a raw HTML block are literal text.
    let mut parser = Parser::new(text).into_offset_iter();
    let mut previous = 0;
    let mut line = 0;
    while let Some((event, range)) = parser.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else {
            continue;
        };
        if !mermaid::is_mermaid(&info) {
            continue;
        }
        line += text.as_bytes()[previous..range.start]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        previous = range.start;
        let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
        let fence: Vec<String> = text[start..range.end].lines().map(str::to_owned).collect();
        let mut body = String::new();
        for (event, _) in parser.by_ref() {
            match event {
                Event::Text(source) => body.push_str(&source),
                Event::End(TagEnd::CodeBlock) => break,
                _ => {}
            }
        }
        let Some(source) = Source::new(&body) else {
            continue;
        };
        blocks.push(BlockSpec::mermaid(
            line..line + fence.len(),
            Region { fence, source },
        ));
        if blocks.len() == MAX_DIAGRAMS {
            break;
        }
    }
    blocks
}

pub(super) fn render(region: &Region, width: usize, ascii: bool, budget: &Budget) -> Vec<BlockRow> {
    if width == 0 {
        return Vec::new();
    }
    match region.source.text(width, ascii, budget) {
        Ok(diagram) => diagram_rows(&diagram, width, ascii),
        Err(message) => failure_rows(region, &message, width),
    }
}

fn diagram_rows(diagram: &TextDiagram, width: usize, ascii: bool) -> Vec<BlockRow> {
    let mut rows: Vec<_> = diagram
        .lines
        .iter()
        .map(|line| {
            let spans = mermaid::parts(line, ascii && !diagram.listed)
                .into_iter()
                .map(|(part, text)| {
                    let role = match part {
                        Part::Label => BlockRole::Plain,
                        Part::Border => BlockRole::Border,
                        Part::Arrow => BlockRole::Edge,
                    };
                    BlockSpan::role(role, text)
                })
                .collect();
            BlockRow::spans(spans)
        })
        .collect();
    if diagram.listed {
        let marker = if ascii {
            "-> wider than window, shown as a list"
        } else {
            "→ wider than window, shown as a list"
        };
        rows.push(BlockRow::spans(vec![BlockSpan::muted(crop(marker, width))]));
    }
    rows
}

fn failure_rows(region: &Region, message: &str, width: usize) -> Vec<BlockRow> {
    let mut rows = region
        .fence
        .iter()
        .map(|line| BlockRow::plain(crop(line, width)))
        .collect::<Vec<_>>();
    rows.push(BlockRow::spans(vec![BlockSpan::muted(crop(
        &format!("mermaid: could not render: {message}"),
        width,
    ))]));
    rows
}

fn crop(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        text.to_string()
    } else {
        truncate_display_width(text, width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        buffer::Buffer,
        config::Config,
        editor::{render_buffer::RenderBuffer, Action, Editor},
        test_utils::EditorTestExt,
        theme::Theme,
    };

    fn joined(rows: &[BlockRow]) -> String {
        rows.iter()
            .map(BlockRow::text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn region(body: &str) -> Region {
        let mut fence = vec!["```mermaid".to_string()];
        fence.extend(body.lines().map(str::to_string));
        fence.push("```".to_string());
        Region {
            fence,
            source: Source::new(body).unwrap(),
        }
    }

    #[test]
    fn finds_mermaid_fences_and_ignores_other_code() {
        let text = "intro\n```rust\nfn main() {}\n```\n```mermaid\ngraph TD\n  A-->B\n```\n    ```mermaid\nhidden\n```\n";
        let blocks = find_blocks(text);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].lines, 4..8);
        let source = &blocks[0].mermaid.as_ref().unwrap().source.clone();
        assert_eq!(*source, Source::new("graph TD\n  A-->B\n").unwrap());
    }

    #[test]
    fn oversized_diagrams_stay_as_source() {
        let huge = "A-->B\n".repeat(128);
        assert!(find_blocks(&format!("~~~mermaid\ngraph TD\n{huge}~~~")).is_empty());
        let many = "~~~mermaid\ngraph TD\nA-->B\n~~~\n".repeat(MAX_DIAGRAMS + 1);
        assert_eq!(find_blocks(&many).len(), MAX_DIAGRAMS);
    }

    #[test]
    fn a_fenced_example_stays_literal_until_its_outer_fence_closes() {
        for outer in ["````", "~~~~"] {
            let text = format!(
                "{outer}markdown\n```mermaid\ngraph TD\nA-->B\n```\n{outer}\n~~~mermaid\ngraph TD\nC-->D\n~~~\n"
            );
            let blocks = find_blocks(&text);
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0].lines, 6..10);
            assert_eq!(
                blocks[0].mermaid.as_ref().unwrap().source,
                Source::new("graph TD\nC-->D\n").unwrap()
            );
        }
        assert!(find_blocks("````text\n```mermaid\ngraph TD\n```").is_empty());
    }

    #[test]
    fn parse_error_keeps_the_fence_and_a_muted_line() {
        let body = "not a diagram at all\n";
        let rows = render(&region(body), 60, false, &Budget::default());
        let text = joined(&rows);
        assert!(text.contains("```mermaid"), "{text}");
        assert!(text.contains("not a diagram at all"), "{text}");
        assert!(text.contains("mermaid: could not render:"), "{text}");
        let muted = rows.last().unwrap();
        assert_eq!(muted.spans[0].role, BlockRole::Muted);
    }

    #[test]
    fn diagrams_fit_the_window_or_become_a_list() {
        let body = "flowchart LR\n    A[AlphaStart] --> B[BetaMiddle] --> C[GammaEnd]\n";
        let wide = render(&region(body), 80, false, &Budget::default());
        assert_eq!(
            joined(&wide),
            "\
┌────────────┐     ┌────────────┐     ┌──────────┐
│ AlphaStart ├────►│ BetaMiddle ├────►│ GammaEnd │
└────────────┘     └────────────┘     └──────────┘"
        );
        assert_eq!(wide[1].spans[0].role, BlockRole::Border);
        assert_eq!(wide[1].spans[1].role, BlockRole::Plain);
        assert!(wide[1]
            .spans
            .iter()
            .any(|span| span.role == BlockRole::Edge));

        let turned = joined(&render(&region(body), 20, false, &Budget::default()));
        assert!(turned.contains('▼'), "{turned}");
        let listed = render(&region(body), 12, false, &Budget::default());
        assert!(
            joined(&listed).contains("→ wider than"),
            "{}",
            joined(&listed)
        );
        assert_eq!(listed.last().unwrap().spans[0].role, BlockRole::Muted);
        for line in turned.lines().chain(joined(&listed).lines()) {
            assert!(display_width(line) <= 20, "{line}");
        }
        let ascii = joined(&render(&region(body), 80, true, &Budget::default()));
        assert!(ascii.contains("| AlphaStart |"), "{ascii}");
        assert!(ascii.is_ascii(), "{ascii}");
    }

    fn markdown_editor(source: &str) -> Editor {
        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.scrolloff = Some(0);
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            72,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(Some("notes.md".into()), source.into())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor
    }

    fn screen(editor: &mut Editor) -> String {
        let mut frame = RenderBuffer::new(72, 24, &Theme::default().style);
        editor.render(&mut frame).unwrap();
        frame
            .cells
            .chunks(frame.width)
            .map(|row| {
                row.iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn motion_skips_a_diagram_and_reveal_shows_the_fence() {
        let source = "before\n```mermaid\nflowchart TD\n    A[Start] --> B[End]\n```\nafter\n";
        let mut editor = markdown_editor(source);
        let before = editor.test_buffer_contents();
        let drawn = screen(&mut editor);
        assert!(drawn.contains("Start"), "{drawn}");
        assert!(!drawn.contains("flowchart TD"), "{drawn}");
        editor.test_execute_action(Action::MoveDown).await.unwrap();
        assert_eq!(editor.test_buffer_line(), 5);
        assert_eq!(editor.test_buffer_contents(), before);
        assert!(editor.test_undo_tree().is_empty());

        editor.window_mut().cy = 1;
        editor.window_mut().vtop = 0;
        let revealed = screen(&mut editor);
        assert!(revealed.contains("flowchart TD"), "{revealed}");
        assert!(editor.test_undo_tree().is_empty());

        editor
            .test_execute_action(Action::ToggleMarkdownMermaid)
            .await
            .unwrap();
        editor.window_mut().cy = 0;
        editor.window_mut().vtop = 0;
        let off = screen(&mut editor);
        assert!(off.contains("flowchart TD"), "{off}");
    }
}
