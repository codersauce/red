//! Width-aware Markdown rendering for source-backed text panels.

use std::{collections::BTreeSet, sync::Arc};

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use unicode_segmentation::UnicodeSegmentation;

use super::pictures::{Pictures, RowPicture, IN_REPLY};
#[cfg(test)]
use super::text_link::TextPanelFileLocation;
use super::text_link::{
    linkify_source_locations, markdown_link_target, TextPanelLink, TextPanelLinkTarget,
};
use crate::{
    highlighter::Highlighter,
    highlighter::StyleInfo,
    images::ImageSource,
    mermaid::{self, Budget, MermaidDrawing},
    theme::{DiffPalette, Style, Theme},
    unicode_utils::display_width,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextPanelSpanStyle {
    User,
    Agent,
    Error,
    Text,
    Heading,
    Strong,
    Emphasis,
    Strikethrough,
    InlineCode,
    Code,
    /// Verbatim diff content carrying an explicit, theme-resolved row background.
    Diff,
    Link,
    Quote,
    Muted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum TextPanelSpanSelection {
    #[default]
    Content,
    Chrome,
    CopySeparator(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CodeBlockChrome {
    Framed,
    Bare,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderedTextSpan {
    pub(crate) text: String,
    pub(crate) style: TextPanelSpanStyle,
    pub(crate) syntax_style: Option<Style>,
    pub(crate) link: Option<TextPanelLink>,
    pub(crate) selection: TextPanelSpanSelection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderedTextLine {
    pub(crate) spans: Vec<RenderedTextSpan>,
    pub(crate) break_after: RenderedTextLineBreak,
    pub(crate) selection: TextPanelLineSelection,
    /// What copying gives instead of the visible text. All rows of one drawing share it.
    pub(crate) copy_source: Option<Arc<str>>,
    /// Pictures that pass through this row, from left to right.
    pub(crate) pictures: Vec<RowPicture>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TextPanelLineSelection {
    #[default]
    Semantic,
    Chrome,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RenderedTextLineBreak {
    Soft,
    SoftSpace,
    #[default]
    Hard,
}

impl RenderedTextLine {
    pub(crate) fn plain(text: String, style: TextPanelSpanStyle) -> Self {
        Self {
            spans: vec![RenderedTextSpan {
                text,
                style,
                syntax_style: None,
                link: None,
                selection: TextPanelSpanSelection::Content,
            }],
            break_after: RenderedTextLineBreak::Hard,
            selection: TextPanelLineSelection::Semantic,
            copy_source: None,
            pictures: Vec::new(),
        }
    }

    pub(crate) fn chrome(text: String, style: TextPanelSpanStyle) -> Self {
        Self {
            spans: vec![RenderedTextSpan {
                text,
                style,
                syntax_style: None,
                link: None,
                selection: TextPanelSpanSelection::Chrome,
            }],
            break_after: RenderedTextLineBreak::Hard,
            selection: TextPanelLineSelection::Chrome,
            copy_source: None,
            pictures: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pictures.is_empty() && self.spans.iter().all(|span| span.text.is_empty())
    }
}

#[derive(Clone, Debug)]
struct StyledToken {
    spans: Vec<RenderedTextSpan>,
    width: usize,
    whitespace: bool,
}

#[derive(Clone, Debug)]
struct ListState {
    next: Option<u64>,
}

#[derive(Clone, Debug)]
struct ItemState {
    marker: String,
    continuation: String,
    needs_marker: bool,
}

#[derive(Clone, Debug, Default)]
struct TableCell {
    spans: Vec<RenderedTextSpan>,
}

#[derive(Clone, Debug)]
struct TableState {
    alignments: Vec<Alignment>,
    header: Vec<TableCell>,
    rows: Vec<Vec<TableCell>>,
    current_row: Vec<TableCell>,
    current_cell: Option<TableCell>,
    in_header: bool,
}

impl TableState {
    fn new(alignments: Vec<Alignment>) -> Self {
        Self {
            alignments,
            header: Vec::new(),
            rows: Vec::new(),
            current_row: Vec::new(),
            current_cell: None,
            in_header: false,
        }
    }

    fn finish_cell(&mut self) {
        if let Some(cell) = self.current_cell.take() {
            self.current_row.push(cell);
        }
    }

    fn finish_row(&mut self) {
        self.finish_cell();
        if self.current_row.is_empty() {
            return;
        }
        let row = std::mem::take(&mut self.current_row);
        if self.in_header {
            self.header = row;
        } else {
            self.rows.push(row);
        }
    }
}

/// What replies, hovers and release notes may use.
pub(crate) fn markdown_options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH
}

struct MarkdownRenderer<'a> {
    width: usize,
    lines: Vec<RenderedTextLine>,
    current: Vec<RenderedTextSpan>,
    styles: Vec<TextPanelSpanStyle>,
    links: Vec<Option<TextPanelLink>>,
    next_link_id: u64,
    lists: Vec<ListState>,
    items: Vec<ItemState>,
    quote_depth: usize,
    code: Option<(String, String)>,
    mermaid: MermaidDrawing,
    budget: Option<&'a Budget>,
    /// The current code block has its closing fence.
    code_closed: bool,
    diagrams: usize,
    /// Only conversations show pictures.
    pictures: Option<&'a Pictures>,
    /// The destination of the open image, until it has a description.
    image: Option<String>,
    /// Pictures of the current paragraph. They go below it.
    below: Vec<ImageSource>,
    code_block_chrome: CodeBlockChrome,
    table: Option<TableState>,
    highlighter: Option<&'a mut Highlighter>,
}

impl<'a> MarkdownRenderer<'a> {
    fn new(
        width: usize,
        highlighter: Option<&'a mut Highlighter>,
        code_block_chrome: CodeBlockChrome,
    ) -> Self {
        Self {
            width,
            lines: Vec::new(),
            current: Vec::new(),
            styles: vec![TextPanelSpanStyle::Agent],
            links: Vec::new(),
            next_link_id: 0,
            lists: Vec::new(),
            items: Vec::new(),
            quote_depth: 0,
            code: None,
            mermaid: MermaidDrawing::Off,
            budget: None,
            code_closed: false,
            diagrams: 0,
            pictures: None,
            image: None,
            below: Vec::new(),
            code_block_chrome,
            table: None,
            highlighter,
        }
    }

    fn render(mut self, text: &str) -> Vec<RenderedTextLine> {
        for (event, range) in Parser::new_ext(text, markdown_options()).into_offset_iter() {
            if matches!(event, Event::Start(Tag::CodeBlock(_))) {
                self.code_closed = has_closing_fence(&text[range]);
            }
            self.event(event);
        }
        self.flush_current();
        while self.lines.last().is_some_and(RenderedTextLine::is_empty) {
            self.lines.pop();
        }
        self.lines
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.append_text(&text),
            Event::Code(text) | Event::InlineMath(text) => {
                self.append_linkified(&text, TextPanelSpanStyle::InlineCode);
            }
            Event::DisplayMath(text) => self.append(&text, TextPanelSpanStyle::Code),
            Event::Html(text) | Event::InlineHtml(text) => self.append_text(&text),
            Event::FootnoteReference(text) => {
                self.append("[", TextPanelSpanStyle::Muted);
                self.append(&text, TextPanelSpanStyle::Muted);
                self.append("]", TextPanelSpanStyle::Muted);
            }
            Event::SoftBreak => self.append(" ", self.current_style()),
            Event::HardBreak => self.flush_current(),
            Event::Rule => {
                self.flush_current();
                self.blank_line();
                let (prefix, _) = self.take_prefixes();
                let rule_width = self.width.saturating_sub(spans_width(&prefix));
                let mut line = RenderedTextLine {
                    spans: prefix,
                    break_after: RenderedTextLineBreak::Hard,
                    selection: TextPanelLineSelection::Chrome,
                    copy_source: None,
                    pictures: Vec::new(),
                };
                push_chrome_span(
                    &mut line.spans,
                    "─".repeat(rule_width),
                    TextPanelSpanStyle::Muted,
                );
                self.lines.push(line);
                self.blank_line();
            }
            Event::TaskListMarker(checked) => {
                self.append(if checked { "☑ " } else { "☐ " }, TextPanelSpanStyle::Muted)
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { .. } => {
                self.flush_current();
                self.blank_line();
                self.append_chrome("▍ ", TextPanelSpanStyle::Heading);
                self.styles.push(TextPanelSpanStyle::Heading);
            }
            Tag::BlockQuote(_) => {
                self.flush_current();
                if self.quote_depth == 0 {
                    self.blank_line();
                }
                self.quote_depth += 1;
                self.styles.push(TextPanelSpanStyle::Quote);
            }
            Tag::CodeBlock(kind) => {
                self.flush_current();
                self.blank_line();
                let language = match kind {
                    CodeBlockKind::Fenced(language) => language
                        .split([',', ' ', '\t'])
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                if self.code_block_chrome == CodeBlockChrome::Framed {
                    let title = if language.is_empty() {
                        "┌─ code".to_string()
                    } else {
                        format!("┌─ {language}")
                    };
                    let (prefix, continuation) = self.take_prefixes();
                    let spans = vec![RenderedTextSpan {
                        text: title,
                        style: TextPanelSpanStyle::Muted,
                        syntax_style: None,
                        link: None,
                        selection: TextPanelSpanSelection::Chrome,
                    }];
                    self.lines
                        .extend(wrap_spans(&spans, self.width, &prefix, &continuation));
                }
                self.code = Some((language, String::new()));
            }
            Tag::List(start) => {
                self.flush_current();
                if self.lists.is_empty() {
                    self.blank_line();
                }
                self.lists.push(ListState { next: start });
            }
            Tag::Item => {
                self.flush_current();
                let marker = match self.lists.last_mut().and_then(|list| list.next.as_mut()) {
                    Some(number) => {
                        let marker = format!("{number}. ");
                        *number = number.saturating_add(1);
                        marker
                    }
                    None => "• ".to_string(),
                };
                self.items.push(ItemState {
                    continuation: " ".repeat(display_width(&marker)),
                    marker,
                    needs_marker: true,
                });
            }
            Tag::Emphasis => self.styles.push(TextPanelSpanStyle::Emphasis),
            Tag::Strong => self.styles.push(TextPanelSpanStyle::Strong),
            Tag::Strikethrough => self.styles.push(TextPanelSpanStyle::Strikethrough),
            Tag::Link { dest_url, .. } => {
                self.styles.push(TextPanelSpanStyle::Link);
                let link = markdown_link_target(&dest_url).map(|target| self.new_link(target));
                self.links.push(link);
            }
            Tag::Image { dest_url, .. } => {
                self.styles.push(TextPanelSpanStyle::Link);
                if let Some(pictures) = self.pictures {
                    if self.table.is_none() {
                        self.below.extend(pictures.in_reply(&dest_url));
                    }
                    self.image = Some(dest_url.into_string());
                }
            }
            Tag::Table(alignments) => {
                self.flush_current();
                self.blank_line();
                self.table = Some(TableState::new(alignments));
            }
            Tag::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.in_header = true;
                    table.current_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.current_row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(table) = self.table.as_mut() {
                    table.current_cell = Some(TableCell::default());
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush_current();
                // pulldown-cmark omits paragraph events in tight lists. Keeping
                // explicit paragraph spacing therefore preserves loose lists
                // without adding gaps to ordinary compact lists.
                if self.quote_depth == 0 {
                    self.blank_line();
                }
            }
            TagEnd::Heading(_) => {
                self.flush_current();
                self.styles.pop();
                self.blank_line();
            }
            TagEnd::BlockQuote(_) => {
                self.flush_current();
                self.quote_depth = self.quote_depth.saturating_sub(1);
                self.styles.pop();
                if self.quote_depth == 0 {
                    self.blank_line();
                }
            }
            TagEnd::CodeBlock => {
                let Some((language, code)) = self.code.take() else {
                    return;
                };
                let (_, continuation) = self.take_prefixes();
                let mut code_prefix = continuation.clone();
                if self.code_block_chrome == CodeBlockChrome::Framed {
                    push_chrome_span(
                        &mut code_prefix,
                        "│ ".to_string(),
                        TextPanelSpanStyle::Muted,
                    );
                }
                let diagram = self.diagram_lines(&language, &code, &code_prefix);
                let code_lines = if let Some(lines) = diagram {
                    self.lines.extend(lines);
                    Vec::new()
                } else {
                    highlighted_code_lines(&language, &code, self.highlighter.as_deref_mut())
                };
                for spans in code_lines {
                    let semantic_blank = spans.iter().all(|span| span.text.is_empty());
                    let first_line = self.lines.len();
                    self.lines.extend(wrap_verbatim(
                        &spans,
                        self.width,
                        &code_prefix,
                        &code_prefix,
                    ));
                    if semantic_blank {
                        for line in &mut self.lines[first_line..] {
                            line.selection = TextPanelLineSelection::Semantic;
                        }
                    }
                }
                if self.code_block_chrome == CodeBlockChrome::Framed {
                    let (_, continuation) = self.take_prefixes();
                    self.lines.extend(wrap_verbatim(
                        &[RenderedTextSpan {
                            text: "└─".to_string(),
                            style: TextPanelSpanStyle::Muted,
                            syntax_style: None,
                            link: None,
                            selection: TextPanelSpanSelection::Chrome,
                        }],
                        self.width,
                        &continuation,
                        &continuation,
                    ));
                }
                self.blank_line();
            }
            TagEnd::List(_) => {
                self.flush_current();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.blank_line();
                }
            }
            TagEnd::Item => {
                self.flush_current();
                self.items.pop();
            }
            TagEnd::Link => {
                self.styles.pop();
                self.links.pop();
            }
            TagEnd::Image => {
                if let Some(destination) = self.image.take() {
                    self.append(
                        super::pictures::name(&destination),
                        TextPanelSpanStyle::Link,
                    );
                }
                self.styles.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::TableCell => {
                if let Some(table) = self.table.as_mut() {
                    table.finish_cell();
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.finish_row();
                    table.in_header = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.finish_row();
                }
            }
            TagEnd::Table => {
                let Some(table) = self.table.take() else {
                    return;
                };
                let (first, continuation) = self.take_prefixes();
                self.lines
                    .extend(render_table(table, self.width, &first, &continuation));
                self.blank_line();
            }
            _ => {}
        }
    }

    /// Rows for a complete Mermaid block, or `None` if it stays as source.
    fn diagram_lines(
        &mut self,
        language: &str,
        code: &str,
        prefix: &[RenderedTextSpan],
    ) -> Option<Vec<RenderedTextLine>> {
        let ascii = match self.mermaid {
            MermaidDrawing::Off => return None,
            MermaidDrawing::Unicode => false,
            MermaidDrawing::Ascii => true,
        };
        if !self.code_closed
            || !mermaid::is_mermaid(language)
            || self.diagrams == mermaid::MAX_DIAGRAMS
        {
            return None;
        }
        self.diagrams += 1;
        let width = self.width.saturating_sub(spans_width(prefix));
        let diagram = mermaid::Source::new(code)?
            .text(width, ascii, self.budget?)
            .ok()?;
        let source: Arc<str> = code.trim_end_matches('\n').into();
        let rows = diagram.lines.iter().map(|text| {
            let mut spans = prefix.to_vec();
            for (part, text) in mermaid::parts(text, ascii && !diagram.listed) {
                let style = match part {
                    mermaid::Part::Label => TextPanelSpanStyle::Agent,
                    mermaid::Part::Border | mermaid::Part::Arrow => TextPanelSpanStyle::Muted,
                };
                push_span(&mut spans, text.to_string(), style);
            }
            RenderedTextLine {
                spans,
                break_after: RenderedTextLineBreak::Hard,
                selection: TextPanelLineSelection::Semantic,
                copy_source: Some(Arc::clone(&source)),
                pictures: Vec::new(),
            }
        });
        Some(rows.collect())
    }

    fn current_style(&self) -> TextPanelSpanStyle {
        self.styles
            .last()
            .copied()
            .unwrap_or(TextPanelSpanStyle::Agent)
    }

    fn append_text(&mut self, text: &str) {
        if let Some((_, code)) = self.code.as_mut() {
            code.push_str(text);
            return;
        }
        self.append_linkified(text, self.current_style());
    }

    fn append(&mut self, text: &str, style: TextPanelSpanStyle) {
        self.append_with_link(text, style, self.links.last().cloned().flatten());
    }

    fn append_chrome(&mut self, text: &str, style: TextPanelSpanStyle) {
        if text.is_empty() {
            return;
        }
        push_chrome_span(&mut self.current, text.to_string(), style);
    }

    fn append_linkified(&mut self, text: &str, style: TextPanelSpanStyle) {
        if let Some(link) = self.links.last().cloned().flatten() {
            self.append_with_link(text, style, Some(link));
            return;
        }
        for (fragment, target) in linkify_source_locations(text) {
            let link = target.map(|target| self.new_link(target));
            let fragment_style = if link.is_some() {
                TextPanelSpanStyle::Link
            } else {
                style
            };
            self.append_with_link(fragment, fragment_style, link);
        }
    }

    fn append_with_link(
        &mut self,
        text: &str,
        style: TextPanelSpanStyle,
        link: Option<TextPanelLink>,
    ) {
        if text.is_empty() {
            return;
        }
        // Any words describe the image.
        self.image = None;
        if let Some(table) = self.table.as_mut() {
            if let Some(cell) = table.current_cell.as_mut() {
                push_span_with_link(&mut cell.spans, text.to_string(), style, link);
            }
            return;
        }
        push_span_with_link(&mut self.current, text.to_string(), style, link);
    }

    fn new_link(&mut self, target: TextPanelLinkTarget) -> TextPanelLink {
        let link = TextPanelLink {
            id: self.next_link_id,
            target,
        };
        self.next_link_id = self.next_link_id.saturating_add(1);
        link
    }

    fn flush_current(&mut self) {
        if self.current.is_empty() {
            return;
        }
        let current = std::mem::take(&mut self.current);
        let (first, continuation) = self.take_prefixes();
        self.lines
            .extend(wrap_spans(&current, self.width, &first, &continuation));
        let below = std::mem::take(&mut self.below);
        if let Some(pictures) = self.pictures.filter(|_| !below.is_empty()) {
            self.lines
                .extend(pictures.rows(&below, &continuation, self.width, IN_REPLY));
        }
    }

    fn take_prefixes(&mut self) -> (Vec<RenderedTextSpan>, Vec<RenderedTextSpan>) {
        let mut first = Vec::new();
        let mut continuation = Vec::new();
        for _ in 0..self.quote_depth {
            push_chrome_span(&mut first, "│ ".to_string(), TextPanelSpanStyle::Quote);
            push_chrome_span(
                &mut continuation,
                "│ ".to_string(),
                TextPanelSpanStyle::Quote,
            );
        }
        for item in &mut self.items {
            let prefix = if item.needs_marker {
                item.needs_marker = false;
                item.marker.clone()
            } else {
                item.continuation.clone()
            };
            push_span(&mut first, prefix, TextPanelSpanStyle::User);
            push_chrome_span(
                &mut continuation,
                item.continuation.clone(),
                TextPanelSpanStyle::Text,
            );
        }
        (first, continuation)
    }

    fn blank_line(&mut self) {
        if self.lines.is_empty() || self.lines.last().is_some_and(RenderedTextLine::is_empty) {
            return;
        }
        self.lines.push(RenderedTextLine {
            spans: Vec::new(),
            break_after: RenderedTextLineBreak::Hard,
            selection: TextPanelLineSelection::Semantic,
            copy_source: None,
            pictures: Vec::new(),
        });
    }
}

pub(crate) fn wrap_plain_text(
    text: &str,
    width: usize,
    style: TextPanelSpanStyle,
) -> Vec<RenderedTextLine> {
    if width == 0 {
        return Vec::new();
    }
    let mut next_link_id = 0;
    text.split('\n')
        .flat_map(|line| {
            let spans = linkified_spans(line.trim_end_matches('\r'), style, &mut next_link_id);
            wrap_spans(&spans, width, &[], &[])
        })
        .collect()
}

fn linkified_spans(
    text: &str,
    style: TextPanelSpanStyle,
    next_link_id: &mut u64,
) -> Vec<RenderedTextSpan> {
    if text.is_empty() {
        return vec![RenderedTextSpan {
            text: String::new(),
            style,
            syntax_style: None,
            link: None,
            selection: TextPanelSpanSelection::Content,
        }];
    }
    linkify_source_locations(text)
        .into_iter()
        .map(|(text, target)| {
            let link = target.map(|target| {
                let link = TextPanelLink {
                    id: *next_link_id,
                    target,
                };
                *next_link_id = next_link_id.saturating_add(1);
                link
            });
            RenderedTextSpan {
                text: text.to_string(),
                style: if link.is_some() {
                    TextPanelSpanStyle::Link
                } else {
                    style
                },
                syntax_style: None,
                link,
                selection: TextPanelSpanSelection::Content,
            }
        })
        .collect()
}

pub(crate) fn render_markdown_lines(text: &str, width: usize) -> Vec<RenderedTextLine> {
    render_markdown_lines_with_highlighter(text, width, None)
}

/// Markdown of a conversation, with complete Mermaid blocks as diagrams and room
/// for local pictures. All messages of one layout share the budget.
pub(crate) fn render_conversation_markdown_lines(
    text: &str,
    width: usize,
    mermaid: MermaidDrawing,
    pictures: &Pictures,
    budget: &Budget,
) -> Vec<RenderedTextLine> {
    if width == 0 || text.is_empty() {
        return Vec::new();
    }
    let mut renderer = MarkdownRenderer::new(width, None, CodeBlockChrome::Framed);
    renderer.mermaid = mermaid;
    renderer.pictures = Some(pictures);
    renderer.budget = Some(budget);
    renderer.render(text)
}

/// Whether a code block ends with its closing fence. While a reply is streaming, the
/// parser ends an open block at the end of the text.
fn has_closing_fence(block: &str) -> bool {
    let Some(marker) = block.chars().next().filter(|ch| matches!(ch, '`' | '~')) else {
        return false;
    };
    let opening = block.chars().take_while(|ch| *ch == marker).count();
    let mut lines = block.trim_end().lines();
    lines.next();
    lines.next_back().is_some_and(|line| {
        // The block can be inside a quote.
        let line = line.trim_start_matches([' ', '\t', '>']);
        line.len() >= opening && line.chars().all(|ch| ch == marker)
    })
}

pub(crate) fn render_markdown_lines_with_highlighter(
    text: &str,
    width: usize,
    highlighter: Option<&mut Highlighter>,
) -> Vec<RenderedTextLine> {
    if width == 0 || text.is_empty() {
        return Vec::new();
    }
    MarkdownRenderer::new(width, highlighter, CodeBlockChrome::Framed).render(text)
}

pub(crate) fn render_hover_markdown_lines_with_highlighter(
    text: &str,
    width: usize,
    highlighter: Option<&mut Highlighter>,
) -> Vec<RenderedTextLine> {
    if width == 0 || text.is_empty() {
        return Vec::new();
    }
    MarkdownRenderer::new(width, highlighter, CodeBlockChrome::Bare).render(text)
}

/// Render source directly, without interpolating it into a Markdown fence.
pub(crate) fn render_code_lines_with_highlighter(
    file: &str,
    source: &str,
    width: usize,
    highlighter: Option<&mut Highlighter>,
) -> Vec<RenderedTextLine> {
    if width == 0 {
        return Vec::new();
    }
    let language = highlighter
        .as_ref()
        .and_then(|value| value.language_id_for_source(Some(file), source))
        .unwrap_or_default()
        .to_owned();
    highlighted_code_lines(&language, source, highlighter)
        .into_iter()
        .flat_map(|spans| wrap_verbatim(&spans, width, &[], &[]))
        .collect()
}

/// Render pre-highlighted source verbatim for a cached text-panel layout.
pub(crate) fn render_code_lines(
    source: &str,
    width: usize,
    styles: &[StyleInfo],
) -> Vec<RenderedTextLine> {
    if width == 0 {
        return Vec::new();
    }
    project_highlighted_lines(source, styles, None)
        .into_iter()
        .flat_map(|spans| wrap_verbatim(&spans, width, &[], &[]))
        .collect()
}

/// Render an exact two-sided edit using the same syntax spans and verbatim
/// wrapping as Markdown code blocks, with the Git workspace's diff palette.
pub(crate) fn render_diff_lines_with_highlighter(
    file: &str,
    before: &str,
    after: &str,
    after_label: &str,
    width: usize,
    theme: &Theme,
    mut highlighter: Option<&mut Highlighter>,
) -> Vec<RenderedTextLine> {
    if width == 0 {
        return Vec::new();
    }
    let detect = |source: &str| {
        highlighter
            .as_ref()
            .and_then(|value| value.language_id_for_source(Some(file), source))
            .unwrap_or_default()
            .to_owned()
    };
    let old_language = detect(before);
    let new_language = detect(after);
    let diff = similar::TextDiff::from_lines(before, after);
    let mut old_lines = BTreeSet::new();
    let mut new_lines = BTreeSet::new();
    for hunk in diff.unified_diff().iter_hunks() {
        for change in hunk.iter_changes() {
            if change.tag() == similar::ChangeTag::Delete {
                old_lines.extend(change.old_index());
            } else {
                new_lines.extend(change.new_index());
            }
        }
    }
    // Parse complete programs separately for correct multiline syntax, but
    // materialize spans only for source lines actually displayed in the diff.
    let old = highlighted_code_lines_selected(
        &old_language,
        before,
        highlighter.as_deref_mut(),
        Some(&old_lines),
    );
    let new = highlighted_code_lines_selected(&new_language, after, highlighter, Some(&new_lines));
    let palette = DiffPalette::new(theme);
    let span = |text: String, style: Style| RenderedTextSpan {
        text,
        style: TextPanelSpanStyle::Diff,
        syntax_style: Some(style),
        link: None,
        selection: TextPanelSpanSelection::Content,
    };
    let mut lines = Vec::new();
    for header in ["--- before".to_owned(), format!("+++ {after_label}")] {
        lines.extend(wrap_verbatim(
            &[span(header, palette.hunk.clone())],
            width,
            &[],
            &[],
        ));
    }
    for hunk in diff.unified_diff().iter_hunks() {
        lines.extend(wrap_verbatim(
            &[span(hunk.header().to_string(), palette.hunk.clone())],
            width,
            &[],
            &[],
        ));
        for change in hunk.iter_changes() {
            let (marker, base, marker_color, source) = match change.tag() {
                similar::ChangeTag::Delete => (
                    "-",
                    &palette.removed,
                    Some(palette.removed_marker),
                    change.old_index().and_then(|index| old.get(index)),
                ),
                similar::ChangeTag::Insert => (
                    "+",
                    &palette.added,
                    Some(palette.added_marker),
                    change.new_index().and_then(|index| new.get(index)),
                ),
                similar::ChangeTag::Equal => (
                    " ",
                    &theme.ui_style.dialog,
                    theme.ui_style.dialog.fg,
                    change.new_index().and_then(|index| new.get(index)),
                ),
            };
            let mut spans = source.cloned().unwrap_or_else(|| {
                vec![span(
                    change
                        .value()
                        .trim_end_matches(['\r', '\n'])
                        .replace('\t', "    "),
                    base.clone(),
                )]
            });
            for value in &mut spans {
                let syntax = value.syntax_style.take().unwrap_or_default();
                value.style = TextPanelSpanStyle::Diff;
                value.syntax_style = Some(Style {
                    fg: syntax.fg.or(base.fg),
                    bg: base.bg,
                    bold: syntax.bold,
                    italic: syntax.italic,
                    underline: syntax.underline,
                });
            }
            let prefix = span(
                marker.into(),
                Style {
                    fg: marker_color.or(base.fg),
                    ..base.clone()
                },
            );
            let mut continuation = prefix.clone();
            continuation.selection = TextPanelSpanSelection::Chrome;
            lines.extend(wrap_verbatim(&spans, width, &[prefix], &[continuation]));
            if change.missing_newline() {
                lines.extend(wrap_verbatim(
                    &[span(
                        "\\ No newline at end of file".into(),
                        palette.hunk.clone(),
                    )],
                    width,
                    &[],
                    &[],
                ));
            }
        }
    }
    lines
}

fn highlighted_code_lines(
    language: &str,
    code: &str,
    highlighter: Option<&mut Highlighter>,
) -> Vec<Vec<RenderedTextSpan>> {
    highlighted_code_lines_selected(language, code, highlighter, None)
}

/// Maintain original capture indices so equal-length captures retain the
/// existing later-capture-wins rule, regardless of the start-order sweep.
struct LineStyleSweep<'a> {
    styles: &'a [StyleInfo],
    ordered: Vec<usize>,
    next: usize,
    active: Vec<usize>,
}

impl<'a> LineStyleSweep<'a> {
    fn new(styles: &'a [StyleInfo]) -> Self {
        let mut ordered = (0..styles.len()).collect::<Vec<_>>();
        ordered.sort_unstable_by_key(|&index| styles[index].start);
        Self {
            styles,
            ordered,
            next: 0,
            active: Vec::new(),
        }
    }

    fn overlapping(&mut self, start: usize, end: usize) -> &[usize] {
        self.active.retain(|&index| self.styles[index].end > start);
        while let Some(&index) = self.ordered.get(self.next) {
            if self.styles[index].start >= end {
                break;
            }
            if self.styles[index].end > start {
                self.active.push(index);
            }
            self.next += 1;
        }
        &self.active
    }
}

fn highlighted_code_lines_selected(
    language: &str,
    code: &str,
    highlighter: Option<&mut Highlighter>,
    selected: Option<&BTreeSet<usize>>,
) -> Vec<Vec<RenderedTextSpan>> {
    if selected.is_some_and(BTreeSet::is_empty) {
        return Vec::new();
    }
    let styles = highlighter
        .and_then(|highlighter| {
            let language = highlighter.language_id_for_name(language)?.to_string();
            highlighter.highlight(&language, code).ok()
        })
        .unwrap_or_default();
    project_highlighted_lines(code, &styles, selected)
}

fn project_highlighted_lines(
    code: &str,
    styles: &[StyleInfo],
    selected: Option<&BTreeSet<usize>>,
) -> Vec<Vec<RenderedTextSpan>> {
    let mut sweep = LineStyleSweep::new(styles);
    let mut lines = Vec::new();
    let mut line_start = 0;

    for (index, raw_line) in code.split_inclusive('\n').enumerate() {
        if selected.is_some_and(|selected| !selected.contains(&index)) {
            lines.push(Vec::new());
            line_start += raw_line.len();
            continue;
        }
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let line_end = line_start + line.len();
        lines.push(highlighted_line(
            code,
            line_start,
            line_end,
            styles,
            sweep.overlapping(line_start, line_end),
        ));
        line_start += raw_line.len();
    }
    lines
}

fn highlighted_line(
    code: &str,
    line_start: usize,
    line_end: usize,
    styles: &[StyleInfo],
    candidates: &[usize],
) -> Vec<RenderedTextSpan> {
    let mut boundaries = vec![line_start, line_end];
    for &index in candidates {
        let style = &styles[index];
        let start = style.start.max(line_start).min(line_end);
        let end = style.end.max(line_start).min(line_end);
        if start < end && code.is_char_boundary(start) && code.is_char_boundary(end) {
            boundaries.push(start);
            boundaries.push(end);
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut spans = Vec::new();
    for range in boundaries.windows(2) {
        let start = range[0];
        let end = range[1];
        if start == end {
            continue;
        }
        let syntax_style = candidates
            .iter()
            .map(|&index| (index, &styles[index]))
            .filter(|(_, style)| style.start <= start && style.end >= end)
            .min_by(|(left_order, left), (right_order, right)| {
                (left.end - left.start)
                    .cmp(&(right.end - right.start))
                    .then_with(|| right_order.cmp(left_order))
            })
            .map(|(_, style)| style.style.clone());
        push_span_with_syntax(
            &mut spans,
            code[start..end].replace('\t', "    "),
            syntax_style,
        );
    }
    if spans.is_empty() {
        push_span_with_syntax(
            &mut spans,
            code[line_start..line_end].replace('\t', "    "),
            None,
        );
    }
    spans
}

pub(crate) fn wrap_spans(
    spans: &[RenderedTextSpan],
    width: usize,
    first_prefix: &[RenderedTextSpan],
    continuation_prefix: &[RenderedTextSpan],
) -> Vec<RenderedTextLine> {
    if width == 0 {
        return Vec::new();
    }
    let tokens = styled_tokens(spans);
    if tokens.is_empty() {
        let spans = fit_prefix(first_prefix, width);
        return vec![RenderedTextLine {
            selection: line_selection(&spans),
            spans,
            break_after: RenderedTextLineBreak::Hard,
            copy_source: None,
            pictures: Vec::new(),
        }];
    }

    let mut lines = Vec::new();
    let mut prefix = fit_prefix(first_prefix, width.saturating_sub(1));
    let mut content_width = 0usize;
    let mut pending_space = None;

    for token in tokens {
        if token.whitespace {
            if content_width > 0 {
                pending_space = token.spans.first().map(|span| {
                    (
                        span.style,
                        span.syntax_style.clone(),
                        span.link.clone(),
                        span.selection.clone(),
                    )
                });
            }
            continue;
        }
        let prefix_width = spans_width(&prefix).saturating_sub(content_width);
        let available = width.saturating_sub(prefix_width).max(1);
        let space_width = usize::from(pending_space.is_some() && content_width > 0);
        if content_width > 0 && content_width + space_width + token.width > available {
            let selection = line_selection(&prefix);
            lines.push(RenderedTextLine {
                spans: prefix,
                break_after: if pending_space.is_some() {
                    RenderedTextLineBreak::SoftSpace
                } else {
                    RenderedTextLineBreak::Soft
                },
                selection,
                copy_source: None,
                pictures: Vec::new(),
            });
            prefix = fit_prefix(continuation_prefix, width.saturating_sub(1));
            content_width = 0;
            pending_space = None;
        }
        if let Some((style, syntax_style, link, selection)) = pending_space.take() {
            if content_width > 0 {
                push_rendered_span(
                    &mut prefix,
                    " ".to_string(),
                    style,
                    syntax_style,
                    link,
                    selection,
                );
                content_width += 1;
            }
        }
        let prefix_width = spans_width(&prefix).saturating_sub(content_width);
        let available = width.saturating_sub(prefix_width).max(1);
        if token.width <= available.saturating_sub(content_width) {
            for span in token.spans {
                push_rendered_span(
                    &mut prefix,
                    span.text,
                    span.style,
                    span.syntax_style,
                    span.link,
                    span.selection,
                );
            }
            content_width += token.width;
            continue;
        }
        for span in token.spans {
            for grapheme in span.text.graphemes(true) {
                let grapheme_width = display_width(grapheme);
                let prefix_width = spans_width(&prefix).saturating_sub(content_width);
                let available = width.saturating_sub(prefix_width).max(1);
                if content_width > 0 && content_width + grapheme_width > available {
                    let selection = line_selection(&prefix);
                    lines.push(RenderedTextLine {
                        spans: prefix,
                        break_after: RenderedTextLineBreak::Soft,
                        selection,
                        copy_source: None,
                        pictures: Vec::new(),
                    });
                    prefix = fit_prefix(continuation_prefix, width.saturating_sub(1));
                    content_width = 0;
                }
                let prefix_width = spans_width(&prefix).saturating_sub(content_width);
                if content_width == 0 && grapheme_width > width.saturating_sub(prefix_width) {
                    prefix.clear();
                }
                if grapheme_width > width {
                    push_rendered_span(
                        &mut prefix,
                        "…".to_string(),
                        span.style,
                        span.syntax_style.clone(),
                        span.link.clone(),
                        span.selection.clone(),
                    );
                    content_width += 1;
                } else {
                    push_rendered_span(
                        &mut prefix,
                        grapheme.to_string(),
                        span.style,
                        span.syntax_style.clone(),
                        span.link.clone(),
                        span.selection.clone(),
                    );
                    content_width += grapheme_width;
                }
            }
        }
    }
    let selection = line_selection(&prefix);
    lines.push(RenderedTextLine {
        spans: prefix,
        break_after: RenderedTextLineBreak::Hard,
        selection,
        copy_source: None,
        pictures: Vec::new(),
    });
    lines
}

fn wrap_verbatim(
    spans: &[RenderedTextSpan],
    width: usize,
    first_prefix: &[RenderedTextSpan],
    continuation_prefix: &[RenderedTextSpan],
) -> Vec<RenderedTextLine> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = fit_prefix(first_prefix, width.saturating_sub(1));
    let mut content_width = 0usize;
    for span in spans {
        for grapheme in span.text.graphemes(true) {
            let grapheme_width = display_width(grapheme);
            let prefix_width = spans_width(&current).saturating_sub(content_width);
            let available = width.saturating_sub(prefix_width).max(1);
            if content_width > 0 && content_width + grapheme_width > available {
                let selection = line_selection(&current);
                lines.push(RenderedTextLine {
                    spans: current,
                    break_after: RenderedTextLineBreak::Soft,
                    selection,
                    copy_source: None,
                    pictures: Vec::new(),
                });
                current = fit_prefix(continuation_prefix, width.saturating_sub(1));
                content_width = 0;
            }
            let prefix_width = spans_width(&current).saturating_sub(content_width);
            if content_width == 0 && grapheme_width > width.saturating_sub(prefix_width) {
                current.clear();
            }
            if grapheme_width > width {
                push_rendered_span(
                    &mut current,
                    "…".to_string(),
                    span.style,
                    span.syntax_style.clone(),
                    span.link.clone(),
                    span.selection.clone(),
                );
                content_width += 1;
            } else {
                push_rendered_span(
                    &mut current,
                    grapheme.to_string(),
                    span.style,
                    span.syntax_style.clone(),
                    span.link.clone(),
                    span.selection.clone(),
                );
                content_width += grapheme_width;
            }
        }
    }
    let selection = line_selection(&current);
    lines.push(RenderedTextLine {
        spans: current,
        break_after: RenderedTextLineBreak::Hard,
        selection,
        copy_source: None,
        pictures: Vec::new(),
    });
    lines
}

fn styled_tokens(spans: &[RenderedTextSpan]) -> Vec<StyledToken> {
    let mut tokens = Vec::<StyledToken>::new();
    for span in spans {
        for grapheme in span.text.graphemes(true) {
            let whitespace = grapheme.chars().all(char::is_whitespace);
            let needs_token = tokens
                .last()
                .is_none_or(|token| token.whitespace != whitespace);
            if needs_token {
                tokens.push(StyledToken {
                    spans: Vec::new(),
                    width: 0,
                    whitespace,
                });
            }
            if let Some(token) = tokens.last_mut() {
                push_rendered_span(
                    &mut token.spans,
                    grapheme.to_string(),
                    span.style,
                    span.syntax_style.clone(),
                    span.link.clone(),
                    span.selection.clone(),
                );
                token.width += display_width(grapheme);
            }
        }
    }
    tokens
}

fn render_table(
    mut table: TableState,
    width: usize,
    first_prefix: &[RenderedTextSpan],
    continuation_prefix: &[RenderedTextSpan],
) -> Vec<RenderedTextLine> {
    let columns = table
        .alignments
        .len()
        .max(table.header.len())
        .max(table.rows.iter().map(Vec::len).max().unwrap_or_default());
    if columns == 0 || width == 0 {
        return Vec::new();
    }
    table.header.resize_with(columns, TableCell::default);
    table.alignments.resize(columns, Alignment::None);
    for row in &mut table.rows {
        row.resize_with(columns, TableCell::default);
    }

    let prefix_width = spans_width(first_prefix).max(spans_width(continuation_prefix));
    let available = width.saturating_sub(prefix_width);
    let gap = 2usize;
    let minimum_column = 6usize;
    let minimum_grid = columns * minimum_column + columns.saturating_sub(1) * gap;
    if available < minimum_grid {
        return render_table_records(table, width, first_prefix, continuation_prefix);
    }

    let widths = (0..columns)
        .map(|column| {
            std::iter::once(&table.header[column])
                .chain(table.rows.iter().map(|row| &row[column]))
                .map(cell_width)
                .max()
                .unwrap_or_default()
                .max(minimum_column)
        })
        .collect::<Vec<_>>();
    let budget = available.saturating_sub(columns.saturating_sub(1) * gap);
    // Shrink the widest columns first, but keep every column at least as wide as
    // its longest word so cells wrap between words. A grid that cannot fit
    // without breaking words reads better as key/value records.
    let longest_words = (0..columns)
        .map(|column| {
            std::iter::once(&table.header[column])
                .chain(table.rows.iter().map(|row| &row[column]))
                .map(longest_word_width)
                .max()
                .unwrap_or_default()
                .clamp(minimum_column, widths[column])
        })
        .collect::<Vec<_>>();
    let Some(widths) = crate::text_layout::fit_column_widths(&widths, &longest_words, budget)
    else {
        return render_table_records(table, width, first_prefix, continuation_prefix);
    };

    let mut lines = Vec::new();
    push_table_row(
        &mut lines,
        &table.header,
        &widths,
        &table.alignments,
        TextPanelSpanStyle::Heading,
        first_prefix,
        continuation_prefix,
        true,
    );
    let mut separator = fit_prefix(continuation_prefix, width);
    for (index, column_width) in widths.iter().enumerate() {
        if index > 0 {
            push_chrome_span(&mut separator, " ".repeat(gap), TextPanelSpanStyle::Muted);
        }
        push_chrome_span(
            &mut separator,
            "━".repeat(*column_width),
            TextPanelSpanStyle::Muted,
        );
    }
    lines.push(RenderedTextLine {
        spans: separator,
        break_after: RenderedTextLineBreak::Hard,
        selection: TextPanelLineSelection::Chrome,
        copy_source: None,
        pictures: Vec::new(),
    });
    for row in &table.rows {
        push_table_row(
            &mut lines,
            row,
            &widths,
            &table.alignments,
            TextPanelSpanStyle::Agent,
            continuation_prefix,
            continuation_prefix,
            false,
        );
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn push_table_row(
    lines: &mut Vec<RenderedTextLine>,
    row: &[TableCell],
    widths: &[usize],
    alignments: &[Alignment],
    default_style: TextPanelSpanStyle,
    first_prefix: &[RenderedTextSpan],
    continuation_prefix: &[RenderedTextSpan],
    force_style: bool,
) {
    let wrapped = row
        .iter()
        .zip(widths)
        .map(|(cell, width)| {
            let spans = if force_style {
                vec![RenderedTextSpan {
                    text: cell_text(cell),
                    style: default_style,
                    syntax_style: None,
                    link: None,
                    selection: TextPanelSpanSelection::Content,
                }]
            } else if cell.spans.is_empty() {
                vec![RenderedTextSpan {
                    text: String::new(),
                    style: default_style,
                    syntax_style: None,
                    link: None,
                    selection: TextPanelSpanSelection::Content,
                }]
            } else {
                cell.spans.clone()
            };
            wrap_spans(&spans, *width, &[], &[])
        })
        .collect::<Vec<_>>();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    for row_line in 0..height {
        let mut output = if row_line == 0 {
            first_prefix.to_vec()
        } else {
            continuation_prefix.to_vec()
        };
        for (column, column_width) in widths.iter().enumerate() {
            if column > 0 {
                push_copy_separator(
                    &mut output,
                    "  ".to_string(),
                    "\t",
                    TextPanelSpanStyle::Muted,
                );
            }
            let spans = wrapped[column]
                .get(row_line)
                .map(|line| line.spans.as_slice())
                .unwrap_or(&[]);
            let used = spans_width(spans);
            let remaining = column_width.saturating_sub(used);
            let (left, right) = match alignments[column] {
                Alignment::Center => (remaining / 2, remaining - remaining / 2),
                Alignment::Right => (remaining, 0),
                Alignment::Left | Alignment::None => (0, remaining),
            };
            push_chrome_span(&mut output, " ".repeat(left), TextPanelSpanStyle::Text);
            for span in spans {
                push_rendered_span(
                    &mut output,
                    span.text.clone(),
                    span.style,
                    span.syntax_style.clone(),
                    span.link.clone(),
                    span.selection.clone(),
                );
            }
            if column + 1 < widths.len() {
                push_chrome_span(&mut output, " ".repeat(right), TextPanelSpanStyle::Text);
            }
        }
        let selection = line_selection(&output);
        lines.push(RenderedTextLine {
            spans: output,
            break_after: RenderedTextLineBreak::Hard,
            selection,
            copy_source: None,
            pictures: Vec::new(),
        });
    }
}

fn render_table_records(
    table: TableState,
    width: usize,
    first_prefix: &[RenderedTextSpan],
    continuation_prefix: &[RenderedTextSpan],
) -> Vec<RenderedTextLine> {
    let mut lines = Vec::new();
    let mut first_line = true;
    for (row_index, row) in table.rows.iter().enumerate() {
        for (header, value) in table.header.iter().zip(row) {
            let label = cell_text(header);
            if label.is_empty() && value.spans.is_empty() {
                continue;
            }
            let prefix = if first_line {
                first_prefix
            } else {
                continuation_prefix
            };
            first_line = false;
            lines.extend(wrap_spans(
                &[RenderedTextSpan {
                    text: label,
                    style: TextPanelSpanStyle::Heading,
                    syntax_style: None,
                    link: None,
                    selection: TextPanelSpanSelection::Content,
                }],
                width,
                prefix,
                continuation_prefix,
            ));

            let mut value_prefix = continuation_prefix.to_vec();
            push_chrome_span(
                &mut value_prefix,
                "  ".to_string(),
                TextPanelSpanStyle::Text,
            );
            let value_spans = if value.spans.is_empty() {
                vec![RenderedTextSpan {
                    text: "—".to_string(),
                    style: TextPanelSpanStyle::Muted,
                    syntax_style: None,
                    link: None,
                    selection: TextPanelSpanSelection::Content,
                }]
            } else {
                value.spans.clone()
            };
            lines.extend(wrap_spans(
                &value_spans,
                width,
                &value_prefix,
                &value_prefix,
            ));
        }
        if row_index + 1 < table.rows.len() {
            let mut separator = fit_prefix(continuation_prefix, width);
            let remaining = width.saturating_sub(spans_width(&separator));
            push_chrome_span(
                &mut separator,
                "─".repeat(remaining),
                TextPanelSpanStyle::Muted,
            );
            lines.push(RenderedTextLine {
                spans: separator,
                break_after: RenderedTextLineBreak::Hard,
                selection: TextPanelLineSelection::Chrome,
                copy_source: None,
                pictures: Vec::new(),
            });
        }
    }
    lines
}

fn cell_text(cell: &TableCell) -> String {
    cell.spans
        .iter()
        .map(|span| span.text.as_str())
        .collect::<String>()
}

fn cell_width(cell: &TableCell) -> usize {
    display_width(&cell_text(cell))
}

fn longest_word_width(cell: &TableCell) -> usize {
    cell_text(cell)
        .split_whitespace()
        .map(display_width)
        .max()
        .unwrap_or_default()
}

fn spans_width(spans: &[RenderedTextSpan]) -> usize {
    spans.iter().map(|span| display_width(&span.text)).sum()
}

fn line_selection(spans: &[RenderedTextSpan]) -> TextPanelLineSelection {
    if !spans.is_empty()
        && spans
            .iter()
            .all(|span| !matches!(span.selection, TextPanelSpanSelection::Content))
    {
        TextPanelLineSelection::Chrome
    } else {
        TextPanelLineSelection::Semantic
    }
}

fn fit_prefix(spans: &[RenderedTextSpan], width: usize) -> Vec<RenderedTextSpan> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for span in spans {
        for grapheme in span.text.graphemes(true) {
            let grapheme_width = display_width(grapheme);
            if used + grapheme_width > width {
                return out;
            }
            push_rendered_span(
                &mut out,
                grapheme.to_string(),
                span.style,
                span.syntax_style.clone(),
                span.link.clone(),
                span.selection.clone(),
            );
            used += grapheme_width;
        }
    }
    out
}

fn push_span(spans: &mut Vec<RenderedTextSpan>, text: String, style: TextPanelSpanStyle) {
    push_span_with_link(spans, text, style, None);
}

fn push_chrome_span(spans: &mut Vec<RenderedTextSpan>, text: String, style: TextPanelSpanStyle) {
    push_rendered_span(
        spans,
        text,
        style,
        None,
        None,
        TextPanelSpanSelection::Chrome,
    );
}

fn push_copy_separator(
    spans: &mut Vec<RenderedTextSpan>,
    display: String,
    copy: impl Into<String>,
    style: TextPanelSpanStyle,
) {
    push_rendered_span(
        spans,
        display,
        style,
        None,
        None,
        TextPanelSpanSelection::CopySeparator(copy.into()),
    );
}

fn push_span_with_link(
    spans: &mut Vec<RenderedTextSpan>,
    text: String,
    style: TextPanelSpanStyle,
    link: Option<TextPanelLink>,
) {
    push_rendered_span(
        spans,
        text,
        style,
        None,
        link,
        TextPanelSpanSelection::Content,
    );
}

fn push_rendered_span(
    spans: &mut Vec<RenderedTextSpan>,
    text: String,
    style: TextPanelSpanStyle,
    syntax_style: Option<Style>,
    link: Option<TextPanelLink>,
    selection: TextPanelSpanSelection,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.style == style
            && last.syntax_style == syntax_style
            && last.link == link
            && last.selection == selection
        {
            last.text.push_str(&text);
            return;
        }
    }
    spans.push(RenderedTextSpan {
        text,
        style,
        syntax_style,
        link,
        selection,
    });
}

fn push_span_with_syntax(
    spans: &mut Vec<RenderedTextSpan>,
    text: String,
    syntax_style: Option<Style>,
) {
    if text.is_empty() {
        return;
    }
    push_rendered_span(
        spans,
        text,
        TextPanelSpanStyle::Code,
        syntax_style,
        None,
        TextPanelSpanSelection::Content,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_projected_lines(code: &str, styles: &[StyleInfo]) -> Vec<Vec<RenderedTextSpan>> {
        let all = (0..styles.len()).collect::<Vec<_>>();
        let mut start = 0;
        code.split_inclusive('\n')
            .map(|raw| {
                let line = raw.strip_suffix('\n').unwrap_or(raw);
                let line = line.strip_suffix('\r').unwrap_or(line);
                let spans = highlighted_line(code, start, start + line.len(), styles, &all);
                start += raw.len();
                spans
            })
            .collect()
    }

    #[test]
    fn line_local_highlighting_preserves_capture_precedence_and_sparse_lines() {
        let code = "alpha\r\nβeta\n\nlast";
        let style = |start, end, bold, italic| StyleInfo {
            start,
            end,
            style: Style {
                bold,
                italic,
                ..Style::default()
            },
        };
        // Deliberately unordered, nested, duplicate, and multiline captures.
        let styles = vec![
            style(7, 12, false, true),
            style(0, code.len(), false, false),
            style(0, 5, true, false),
            style(0, 5, false, true),
            style(9, 11, true, true),
        ];
        let expected = legacy_projected_lines(code, &styles);
        assert_eq!(project_highlighted_lines(code, &styles, None), expected);
        assert_eq!(
            expected[0][0]
                .syntax_style
                .as_ref()
                .map(|style| (style.bold, style.italic)),
            Some((false, true))
        );
        let selected = BTreeSet::from([1, 3]);
        let sparse = project_highlighted_lines(code, &styles, Some(&selected));
        for (index, line) in sparse.iter().enumerate() {
            if selected.contains(&index) {
                assert_eq!(*line, expected[index]);
            } else {
                assert!(line.is_empty());
            }
        }
    }

    #[test]
    fn line_style_sweep_does_not_revisit_unrelated_file_captures() {
        let row_count = 10_000;
        let styles = (0..row_count)
            .rev()
            .map(|row| StyleInfo {
                start: row * 12,
                end: row * 12 + 11,
                style: Style::default(),
            })
            .collect::<Vec<_>>();
        let mut sweep = LineStyleSweep::new(&styles);
        let candidates = (0..row_count)
            .map(|row| sweep.overlapping(row * 12, row * 12 + 11).len())
            .sum::<usize>();
        assert_eq!(candidates, row_count);
        assert_eq!(sweep.next, styles.len());
    }

    #[test]
    fn line_local_highlighting_matches_real_rust_captures() {
        let theme = crate::theme::parse_vscode_theme("themes/red.json").unwrap();
        let mut highlighter = Highlighter::new(&theme).unwrap();
        let source = (0..150)
            .map(|i| format!("// item {i}\nfn item_{i}(value: usize) -> usize {{ value + {i} }}\n"))
            .collect::<String>();
        let styles = highlighter.highlight("rust", &source).unwrap();
        assert!(!styles.is_empty());
        assert_eq!(
            project_highlighted_lines(&source, &styles, None),
            legacy_projected_lines(&source, &styles)
        );
    }

    fn plain(lines: &[RenderedTextLine]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }

    fn assert_fits(lines: &[RenderedTextLine], width: usize) {
        assert!(
            lines.iter().all(|line| spans_width(&line.spans) <= width),
            "a rendered line exceeded {width} columns: {:?}",
            plain(lines)
        );
    }

    #[test]
    fn plain_text_wraps_at_words_and_preserves_logical_blank_lines() {
        let lines = wrap_plain_text(
            "alpha beta gamma\n\nlast line",
            11,
            TextPanelSpanStyle::Text,
        );

        assert_eq!(plain(&lines), ["alpha beta", "gamma", "", "last line"]);
        assert_fits(&lines, 11);
    }

    #[test]
    fn unicode_and_long_tokens_wrap_without_splitting_graphemes() {
        let family = "👨‍👩‍👧‍👦";
        let lines = wrap_plain_text(
            &format!("A{family}B e\u{301} cafe abcdefghijklmnop"),
            6,
            TextPanelSpanStyle::Text,
        );
        let joined = plain(&lines).join("");

        assert!(joined.contains(family));
        assert!(joined.contains("e\u{301}"));
        assert!(joined.contains("abcdefghijklmnop"));
        assert_fits(&lines, 6);
    }

    #[test]
    fn markdown_renders_semantic_blocks_and_inline_styles() {
        let lines = render_markdown_lines(
            "# Accepted arguments\n\nA **strong** and *emphasized* ~~removed~~ `value` with a [link](https://example.com).\n\n> quoted words\n\n```rust\nfn main() {}\n```",
            44,
        );
        let output = plain(&lines).join("\n");

        assert!(output.contains("▍ Accepted arguments"));
        assert!(output.contains("│ quoted words"));
        assert!(output.contains("┌─ rust"));
        assert!(output.contains("│ fn main() {}"));
        assert!(output.contains("└─"));
        assert!(!output.contains("**"));
        assert!(!output.contains("~~"));
        assert!(!output.contains('`'));
        assert!(lines
            .iter()
            .flatten_spans()
            .any(|span| { span.text == "strong" && span.style == TextPanelSpanStyle::Strong }));
        assert!(lines.iter().flatten_spans().any(|span| {
            span.text == "emphasized" && span.style == TextPanelSpanStyle::Emphasis
        }));
        assert!(lines.iter().flatten_spans().any(|span| {
            span.text == "removed" && span.style == TextPanelSpanStyle::Strikethrough
        }));
        assert!(lines
            .iter()
            .flatten_spans()
            .any(|span| { span.text == "value" && span.style == TextPanelSpanStyle::InlineCode }));
        assert!(lines.iter().flatten_spans().any(|span| {
            span.text == "link"
                && span.style == TextPanelSpanStyle::Link
                && span.link.as_ref().is_some_and(|link| {
                    link.target
                        == TextPanelLinkTarget::ExternalUrl("https://example.com".to_string())
                })
        }));
        assert_fits(&lines, 44);
    }

    fn conversation(text: &str, width: usize, mermaid: MermaidDrawing) -> Vec<RenderedTextLine> {
        let pictures = Pictures::default();
        render_conversation_markdown_lines(text, width, mermaid, &pictures, &Budget::default())
    }

    #[test]
    fn a_conversation_draws_only_complete_mermaid_blocks() {
        let open = "Look:\n\n```mermaid\nflowchart TD\n  A[Start] --> B[End]\n";
        let draw = |text: &str, width| conversation(text, width, MermaidDrawing::Unicode);
        for partial in [open.to_string(), format!("{open}``")] {
            let output = plain(&draw(&partial, 40)).join("\n");
            assert!(output.contains("flowchart TD"), "{output}");
        }
        for complete in [
            format!("{open}```"),
            format!("{open}```\n\nDone."),
            open.replace("```", "~~~~") + "~~~~",
            format!("> {}\n> ```", open[7..].trim_end().replace('\n', "\n> ")),
            format!("1. {}\n   ```", open[7..].trim_end().replace('\n', "\n   ")),
        ] {
            let lines = draw(&complete, 40);
            let output = plain(&lines).join("\n");
            assert!(output.contains("│ Start │"), "{output}");
            assert!(output.contains("┌─ mermaid"), "{output}");
            assert!(!output.contains("flowchart TD"), "{output}");
            let sources: Vec<_> = lines
                .iter()
                .filter_map(|line| line.copy_source.as_ref())
                .collect();
            assert_eq!(&*sources[0].clone(), "flowchart TD\n  A[Start] --> B[End]");
            assert!(sources.iter().all(|source| Arc::ptr_eq(source, sources[0])));
        }
        let complete = format!("{open}```");
        for width in 1..30 {
            assert_fits(&draw(&complete, width), width);
        }
        let ascii = conversation(&complete, 40, MermaidDrawing::Ascii);
        assert!(plain(&ascii).join("\n").contains("| Start |"));
        for source in [
            conversation(&complete, 40, MermaidDrawing::Off),
            render_markdown_lines(&complete, 40),
            draw("```mermaid\nnot a diagram\n```", 40),
        ] {
            assert!(source.iter().all(|line| line.copy_source.is_none()));
            assert!(plain(&source).join("\n").contains(if source.len() == 3 {
                "not a"
            } else {
                "A[Start]"
            }));
        }
    }

    #[test]
    fn source_locations_are_links_in_plain_and_markdown_text() {
        let plain_lines = wrap_plain_text("See src/editor.rs:42:7.", 80, TextPanelSpanStyle::Text);
        let markdown_lines = render_markdown_lines("Open `README.md:8`.", 80);

        let plain_link = plain_lines
            .iter()
            .flatten_spans()
            .find_map(|span| span.link.as_ref())
            .unwrap();
        assert_eq!(
            plain_link.target,
            TextPanelLinkTarget::File {
                path: "src/editor.rs".to_string(),
                location: Some(TextPanelFileLocation {
                    line: 42,
                    column: 7,
                }),
            }
        );
        let markdown_link = markdown_lines
            .iter()
            .flatten_spans()
            .find_map(|span| span.link.as_ref())
            .unwrap();
        assert_eq!(
            markdown_link.target,
            TextPanelLinkTarget::File {
                path: "README.md".to_string(),
                location: Some(TextPanelFileLocation { line: 8, column: 1 }),
            }
        );
    }

    #[test]
    fn loose_ordered_steps_keep_spacing_after_prose_and_code() {
        let markdown = "1. Check Go:\n\n   ```sh\n   go version\n   ```\n\n   Install it if needed.\n\n2. Create the project:\n\n   ```sh\n   mkdir myapp\n   ```\n\n   Choose a module path.\n\n3. Save main.go:\n\n   ```go\n   package main\n   ```\n\n4. Run it:\n\n   ```sh\n   go run .\n   ```\n\nTo build, run `go build .`.";
        for width in [24, 80] {
            let lines = render_markdown_lines(markdown, width);
            let output = plain(&lines);
            for marker in ["2. ", "3. ", "4. "] {
                let index = output
                    .iter()
                    .position(|line| line.starts_with(marker))
                    .unwrap();
                assert_eq!(
                    output[index - 1],
                    "",
                    "missing gap before {marker} at width {width}: {output:?}"
                );
                assert!(
                    !output[index - 2].is_empty(),
                    "duplicate gap before {marker}"
                );
            }
            assert!(output
                .iter()
                .any(|line| line.contains("Install it if needed.")));
            assert!(output
                .iter()
                .any(|line| line.contains("Choose a module path.")));
            assert_fits(&lines, width);
        }
    }

    #[test]
    fn tight_lists_stay_compact_and_loose_paragraphs_stay_separate() {
        assert_eq!(
            plain(&render_markdown_lines("1. one\n2. two\n3. three", 40)),
            ["1. one", "2. two", "3. three"]
        );
        assert_eq!(
            plain(&render_markdown_lines("- one\n- two", 40)),
            ["• one", "• two"]
        );
        assert_eq!(
            plain(&render_markdown_lines(
                "1. first paragraph\n\n   second paragraph\n\n2. next item",
                40
            )),
            [
                "1. first paragraph",
                "",
                "   second paragraph",
                "",
                "2. next item"
            ]
        );
        assert_eq!(
            plain(&render_markdown_lines(
                "- outer\n  - nested one\n  - nested two\n- next",
                40
            )),
            ["• outer", "  • nested one", "  • nested two", "• next"]
        );
    }

    #[test]
    fn nested_lists_tasks_and_continuations_keep_indentation() {
        let lines = render_markdown_lines(
            "1. parent item that needs to wrap cleanly\n   - [x] nested complete item\n   - [ ] nested pending item",
            25,
        );
        let output = plain(&lines);

        assert_eq!(output[0], "1. parent item that needs");
        assert_eq!(output[1], "   to wrap cleanly");
        assert!(output.iter().any(|line| line.starts_with("   • ☑ nested")));
        assert!(output.iter().any(|line| line.starts_with("   • ☐ nested")));
        assert_fits(&lines, 25);
    }

    #[test]
    fn screenshot_like_arguments_table_becomes_a_readable_grid() {
        let markdown = "Accepted public arguments:\n\n| Argument | Meaning |\n|---|---|\n| `[FILES...]` | Zero or more files to open/edit. |\n| `-r, --root <PATH>` | Change working directory to PATH. |\n| `--agent-check` | Report Codex app-server readiness. |\n| `--detach[=<SESSION>]` | Start a detachable editor session. |\n| `--help` | Provided automatically by Clap. |";
        let lines = render_markdown_lines(markdown, 50);
        let output = plain(&lines);

        assert!(output
            .iter()
            .any(|line| line.contains("Argument") && line.contains("Meaning")));
        assert!(output.iter().any(|line| line.contains('━')));
        assert!(output.iter().any(|line| line.contains("[FILES...]")));
        assert!(output.iter().any(|line| line.contains("--agent-check")));
        assert!(output.iter().all(|line| !line.contains("|---|")));
        assert!(output.iter().all(|line| !line.starts_with('|')));
        assert_fits(&lines, 50);
    }

    #[test]
    fn narrow_table_columns_wrap_between_words() {
        let markdown = "| Area | Kind |\n|---|---|\n| Configuration settings | administrative |\n| UI | small |";
        let output = plain(&render_markdown_lines(markdown, 29));

        // Every word of the source survives intact on some rendered line.
        for word in ["Configuration", "settings", "administrative"] {
            assert!(
                output
                    .iter()
                    .any(|line| line.split_whitespace().any(|token| token == word)),
                "{word:?} was broken across lines: {output:#?}"
            );
        }
        assert!(output.iter().any(|line| line.contains('━')));

        // When the longest words cannot sit side by side, records keep them whole.
        let markdown = "| Function | File | Purpose |\n|---|---|---|\n| format_cents | src/report.rs | Formats cents with fractional digits. |";
        let output = plain(&render_markdown_lines(markdown, 34));
        assert!(output.iter().all(|line| !line.contains('━')), "{output:#?}");
        for word in ["format_cents", "src/report.rs", "fractional"] {
            assert!(
                output.iter().any(|line| line.contains(word)),
                "{word:?}: {output:#?}"
            );
        }
    }

    #[test]
    fn narrow_table_falls_back_to_key_value_records() {
        let markdown = "| Argument | Meaning |\n|---|---|\n| `--root <PATH>` | Change working directory. |\n| `--help` | Show help. |";
        let lines = render_markdown_lines(markdown, 13);
        let output = plain(&lines);

        assert_eq!(output[0], "Argument");
        assert!(output.iter().any(|line| line.starts_with("  --root")));
        assert!(output.iter().any(|line| line == "Meaning"));
        assert!(output.iter().any(|line| line.contains('─')));
        assert!(output.iter().all(|line| !line.contains('━')));
        assert_fits(&lines, 13);
    }

    #[test]
    fn zero_width_is_safe_for_plain_and_markdown() {
        assert!(wrap_plain_text("hello", 0, TextPanelSpanStyle::Text).is_empty());
        assert!(render_markdown_lines("# hello\n\n| a | b |\n|-|-|\n| c | d |", 0).is_empty());
    }

    #[test]
    fn rendered_content_stays_within_every_narrow_width() {
        let markdown = "# 漢字 and emoji 👩‍💻\n\n- a verylongtokenwithnowhitespace\n\n| Argument | Meaning |\n|---|---|\n| `--root` | CJK 漢字 and emoji 👩‍💻 |\n\n```rust\nprintln!(\"👩‍💻 漢字\");\n```";

        for width in 1..=52 {
            let lines = render_markdown_lines(markdown, width);
            assert_fits(&lines, width);
        }
    }

    trait FlattenSpans<'a> {
        fn flatten_spans(self) -> Box<dyn Iterator<Item = &'a RenderedTextSpan> + 'a>;
    }

    impl<'a> FlattenSpans<'a> for std::slice::Iter<'a, RenderedTextLine> {
        fn flatten_spans(self) -> Box<dyn Iterator<Item = &'a RenderedTextSpan> + 'a> {
            Box::new(self.flat_map(|line| line.spans.iter()))
        }
    }
}
