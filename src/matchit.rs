//! Configurable matching motions for brackets and language-specific token groups.
//!
//! Match discovery combines literal pairs with syntax-aware token groups configured per
//! language. Returned positions use editor grapheme coordinates; tree-sitter byte spans
//! are converted before crossing the module boundary.

use std::collections::HashMap;

use regex::Regex;

use crate::{
    buffer::{Buffer, BufferId},
    config::{MatchitConfig, MatchitLanguageConfig},
    undo::{TextPosition, TextRange},
};

/// Lazily indexes configured single-character delimiter pairs for one buffer revision.
///
/// The index walks the structurally shared rope directly instead of flattening the
/// document or running the more expansive `%` motion tokenizer on every cursor move.
#[derive(Debug)]
pub(crate) struct BracketMatchCache {
    buffer_id: BufferId,
    revision: u64,
    configured_pairs: Vec<[String; 2]>,
    is_rust: bool,
    matches: HashMap<usize, usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BracketScanState {
    Code,
    SingleQuoted,
    DoubleQuoted,
    LineComment,
    BlockComment,
}

impl BracketMatchCache {
    /// Returns whether the position contains a configured single-character delimiter.
    pub(crate) fn is_configured_delimiter(
        buffer: &Buffer,
        position: TextPosition,
        config: &MatchitConfig,
    ) -> bool {
        let rope = buffer.contents_snapshot();
        let character_index = buffer.position_to_char_idx(position);
        let Some(character) = rope.get_char(character_index) else {
            return false;
        };

        configured_delimiter(character, config)
    }

    /// Returns the partner only when the cursor is directly on a configured delimiter.
    pub(crate) fn matching_position(
        cache: &mut Option<Self>,
        buffer: &Buffer,
        cursor: TextPosition,
        config: &MatchitConfig,
        language: Option<&str>,
    ) -> Option<TextPosition> {
        let is_rust = language == Some("rust");
        let rope = buffer.contents_snapshot();
        let cursor_index = buffer.position_to_char_idx(cursor);
        let character = rope.get_char(cursor_index)?;
        if !configured_delimiter(character, config) {
            return None;
        }

        let cache_is_current = cache.as_ref().is_some_and(|entry| {
            entry.buffer_id == buffer.id()
                && entry.revision == buffer.revision()
                && entry.is_rust == is_rust
                && entry.configured_pairs == config.pairs
        });
        if !cache_is_current {
            *cache = Some(Self::build(buffer, &rope, config, is_rust));
        }

        cache
            .as_ref()?
            .matches
            .get(&cursor_index)
            .copied()
            .map(|index| buffer.char_idx_to_position(index))
    }

    fn build(buffer: &Buffer, rope: &ropey::Rope, config: &MatchitConfig, is_rust: bool) -> Self {
        let pairs = config
            .pairs
            .iter()
            .filter_map(|pair| Some((single_character(&pair[0])?, single_character(&pair[1])?)))
            .collect::<Vec<_>>();
        let mut stacks = vec![Vec::<usize>::new(); pairs.len()];
        let mut matches = HashMap::new();
        let mut characters = rope.chars().enumerate().peekable();
        let mut state = BracketScanState::Code;
        let mut escaped = false;
        while let Some((index, character)) = characters.next() {
            match state {
                BracketScanState::LineComment => {
                    if character == '\n' {
                        state = BracketScanState::Code;
                    }
                }
                BracketScanState::BlockComment => {
                    if character == '*' && characters.peek().is_some_and(|(_, next)| *next == '/') {
                        characters.next();
                        state = BracketScanState::Code;
                    }
                }
                BracketScanState::SingleQuoted | BracketScanState::DoubleQuoted => {
                    let quote = if state == BracketScanState::SingleQuoted {
                        '\''
                    } else {
                        '"'
                    };
                    if escaped {
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == quote {
                        state = BracketScanState::Code;
                    }
                }
                BracketScanState::Code => {
                    if character == '/' {
                        match characters.peek().map(|(_, next)| *next) {
                            Some('/') => {
                                characters.next();
                                state = BracketScanState::LineComment;
                                continue;
                            }
                            Some('*') => {
                                characters.next();
                                state = BracketScanState::BlockComment;
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if character == '\'' {
                        if is_rust
                            && is_rust_lifetime_start(
                                rope.get_char(index.saturating_add(1)),
                                rope.get_char(index.saturating_add(2)),
                            )
                        {
                            continue;
                        }
                        state = BracketScanState::SingleQuoted;
                        continue;
                    }
                    if character == '"' {
                        state = BracketScanState::DoubleQuoted;
                        continue;
                    }

                    for (pair_index, (open, close)) in pairs.iter().copied().enumerate() {
                        if character == open {
                            stacks[pair_index].push(index);
                        } else if character == close {
                            if let Some(open_index) = stacks[pair_index].pop() {
                                matches.insert(open_index, index);
                                matches.insert(index, open_index);
                            }
                        }
                    }
                }
            }
        }

        Self {
            buffer_id: buffer.id(),
            revision: buffer.revision(),
            configured_pairs: config.pairs.clone(),
            is_rust,
            matches,
        }
    }
}

fn configured_delimiter(character: char, config: &MatchitConfig) -> bool {
    config.pairs.iter().any(|pair| {
        single_character(&pair[0]) == Some(character)
            || single_character(&pair[1]) == Some(character)
    })
}

fn single_character(token: &str) -> Option<char> {
    let mut characters = token.chars();
    let character = characters.next()?;
    characters.next().is_none().then_some(character)
}

/// Distinguishes a Rust lifetime or loop label from a quoted character.
/// The caller has already found the apostrophe; an immediate closing quote
/// keeps character literals such as `'a'` and `'_'` in the quoted path.
fn is_rust_lifetime_start(next: Option<char>, after_next: Option<char>) -> bool {
    next.is_some_and(|character| character == '_' || character.is_alphabetic())
        && after_next != Some('\'')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchDirection {
    Forward,
    Backward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    Charwise,
    Linewise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchMotion {
    pub target: TextPosition,
    pub target_end: TextPosition,
    pub kind: MatchKind,
}

impl MatchMotion {
    pub fn range_from(self, start: TextPosition) -> TextRange {
        if self.kind == MatchKind::Linewise {
            let (start_line, end_line) = if start.line <= self.target.line {
                (start.line, self.target.line + 1)
            } else {
                (self.target.line, start.line + 1)
            };
            return TextRange::new(
                TextPosition::new(start_line, 0),
                TextPosition::new(end_line, 0),
            );
        }

        if position_le(start, self.target) {
            TextRange::new(start, self.target_end)
        } else {
            TextRange::new(self.target, advance_position(start))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenRole {
    Open,
    Middle,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Pair,
    Comment,
    Preprocessor,
    Language,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    start: usize,
    end: usize,
    group: usize,
    item: usize,
    role: TokenRole,
    kind: TokenKind,
    linewise: bool,
}

#[derive(Debug, Clone)]
struct Group {
    kind: TokenKind,
    patterns: Vec<Pattern>,
    linewise: bool,
}

#[derive(Debug, Clone)]
enum Pattern {
    Literal(String),
    Regex(Regex),
}

impl Pattern {
    fn literal(value: impl Into<String>) -> Self {
        Self::Literal(value.into())
    }

    fn regex(value: &str) -> Option<Self> {
        Regex::new(value).ok().map(Self::Regex)
    }
}

#[derive(Debug)]
struct Document {
    text: String,
    line_starts: Vec<usize>,
}

impl Document {
    fn new(text: &str) -> Self {
        let mut line_starts = vec![0];
        for (idx, c) in text.chars().enumerate() {
            if c == '\n' {
                line_starts.push(idx + 1);
            }
        }
        Self {
            text: text.to_string(),
            line_starts,
        }
    }

    fn chars(&self) -> Vec<char> {
        self.text.chars().collect()
    }

    fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    fn offset_for_position(&self, position: TextPosition) -> usize {
        let line_start = self
            .line_starts
            .get(position.line)
            .copied()
            .unwrap_or_else(|| self.char_len());
        let line_end = self
            .line_starts
            .get(position.line + 1)
            .copied()
            .map(|end| end.saturating_sub(1))
            .unwrap_or_else(|| self.char_len());
        line_start + position.character.min(line_end.saturating_sub(line_start))
    }

    fn position_for_offset(&self, offset: usize) -> TextPosition {
        let offset = offset.min(self.char_len());
        let line = match self.line_starts.binary_search(&offset) {
            Ok(line) => line,
            Err(next) => next.saturating_sub(1),
        };
        TextPosition::new(line, offset.saturating_sub(self.line_starts[line]))
    }

    fn line_bounds(&self, line: usize) -> (usize, usize) {
        let start = self.line_starts.get(line).copied().unwrap_or(0);
        let end = self
            .line_starts
            .get(line + 1)
            .copied()
            .map(|end| end.saturating_sub(1))
            .unwrap_or_else(|| self.char_len());
        (start, end)
    }
}

pub fn find_motion(
    text: &str,
    cursor: TextPosition,
    language_id: Option<&str>,
    config: &MatchitConfig,
    direction: MatchDirection,
) -> Option<MatchMotion> {
    let doc = Document::new(text);
    let tokens = tokens_for_document(&doc, language_id, config);
    let cursor_offset = doc.offset_for_position(cursor);
    let token = choose_token_on_line(&doc, &tokens, cursor.line, cursor_offset)?;
    let target = match direction {
        MatchDirection::Forward => matching_token(&tokens, token, MatchDirection::Forward),
        MatchDirection::Backward => matching_token(&tokens, token, MatchDirection::Backward),
    }?;
    Some(motion_for_token(&doc, target))
}

pub fn find_unmatched_group(
    text: &str,
    cursor: TextPosition,
    language_id: Option<&str>,
    config: &MatchitConfig,
    direction: MatchDirection,
) -> Option<MatchMotion> {
    let doc = Document::new(text);
    let tokens = tokens_for_document(&doc, language_id, config);
    let cursor_offset = doc.offset_for_position(cursor);
    let target = match direction {
        MatchDirection::Backward => unmatched_before(&tokens, cursor_offset),
        MatchDirection::Forward => unmatched_after(&tokens, cursor_offset),
    }?;
    Some(motion_for_token(&doc, target))
}

pub fn select_around(
    text: &str,
    cursor: TextPosition,
    language_id: Option<&str>,
    config: &MatchitConfig,
) -> Option<TextRange> {
    let doc = Document::new(text);
    let tokens = tokens_for_document(&doc, language_id, config);
    let cursor_offset = doc.offset_for_position(cursor);
    let token = containing_pair(&tokens, cursor_offset)?;
    let target = matching_token(&tokens, token, MatchDirection::Forward)
        .or_else(|| matching_token(&tokens, token, MatchDirection::Backward))?;
    let start = token.start.min(target.start);
    let end = token.end.max(target.end);
    Some(TextRange::new(
        doc.position_for_offset(start),
        doc.position_for_offset(end),
    ))
}

fn tokens_for_document(
    doc: &Document,
    language_id: Option<&str>,
    config: &MatchitConfig,
) -> Vec<Token> {
    let groups = groups_for_config(language_id, config);
    let skip_ranges = skip_ranges(doc, language_id);
    let mut tokens = Vec::new();
    for (group_idx, group) in groups.iter().enumerate() {
        collect_group_tokens(doc, group_idx, group, &skip_ranges, &mut tokens);
    }
    collect_tag_tokens(doc, groups.len(), &mut tokens);
    tokens.sort_by_key(|token| (token.start, token.end));
    tokens
}

fn groups_for_config(language_id: Option<&str>, config: &MatchitConfig) -> Vec<Group> {
    let mut groups = Vec::new();
    for pair in &config.pairs {
        groups.push(Group {
            kind: TokenKind::Pair,
            patterns: vec![Pattern::literal(&pair[0]), Pattern::literal(&pair[1])],
            linewise: false,
        });
    }

    groups.push(Group {
        kind: TokenKind::Comment,
        patterns: vec![Pattern::literal("/*"), Pattern::literal("*/")],
        linewise: false,
    });
    groups.push(Group {
        kind: TokenKind::Preprocessor,
        patterns: vec![
            Pattern::regex(r"(?m)^\s*#\s*(?:if|ifdef|ifndef)\b").unwrap(),
            Pattern::regex(r"(?m)^\s*#\s*(?:elif|else)\b").unwrap(),
            Pattern::regex(r"(?m)^\s*#\s*endif\b").unwrap(),
        ],
        linewise: true,
    });

    if config.enabled {
        if let Some(language_id) = language_id {
            groups.extend(builtin_language_groups(language_id));
            if let Some(language) = config.languages.get(language_id) {
                groups.extend(config_language_groups(language));
            }
        }
    }

    groups
}

fn builtin_language_groups(language_id: &str) -> Vec<Group> {
    match language_id {
        "bash" => vec![Group {
            kind: TokenKind::Language,
            patterns: vec![
                Pattern::regex(r"\bif\b").unwrap(),
                Pattern::regex(r"\b(?:elif|else)\b").unwrap(),
                Pattern::regex(r"\bfi\b").unwrap(),
            ],
            linewise: false,
        }],
        _ => Vec::new(),
    }
}

fn config_language_groups(language: &MatchitLanguageConfig) -> Vec<Group> {
    language
        .groups
        .iter()
        .filter(|group| group.len() >= 2)
        .filter_map(|group| {
            let patterns = group
                .iter()
                .map(|pattern| Pattern::regex(pattern))
                .collect::<Option<Vec<_>>>()?;
            Some(Group {
                kind: TokenKind::Language,
                patterns,
                linewise: false,
            })
        })
        .collect()
}

fn collect_group_tokens(
    doc: &Document,
    group_idx: usize,
    group: &Group,
    skip_ranges: &[(usize, usize)],
    tokens: &mut Vec<Token>,
) {
    for (item_idx, pattern) in group.patterns.iter().enumerate() {
        match pattern {
            Pattern::Literal(value) => {
                collect_literal_tokens(doc, group_idx, group, item_idx, value, skip_ranges, tokens)
            }
            Pattern::Regex(regex) => {
                collect_regex_tokens(doc, group_idx, group, item_idx, regex, skip_ranges, tokens)
            }
        }
    }
}

fn collect_literal_tokens(
    doc: &Document,
    group_idx: usize,
    group: &Group,
    item_idx: usize,
    value: &str,
    skip_ranges: &[(usize, usize)],
    tokens: &mut Vec<Token>,
) {
    let chars = doc.chars();
    let pattern = value.chars().collect::<Vec<_>>();
    if pattern.is_empty() || pattern.len() > chars.len() {
        return;
    }

    for start in 0..=chars.len() - pattern.len() {
        let end = start + pattern.len();
        if chars[start..end] == pattern && should_keep_token(group.kind, start, end, skip_ranges) {
            tokens.push(token(group_idx, item_idx, start, end, group));
        }
    }
}

fn collect_regex_tokens(
    doc: &Document,
    group_idx: usize,
    group: &Group,
    item_idx: usize,
    regex: &Regex,
    skip_ranges: &[(usize, usize)],
    tokens: &mut Vec<Token>,
) {
    for match_ in regex.find_iter(&doc.text) {
        let start = doc.text[..match_.start()].chars().count();
        let end = start + match_.as_str().chars().count();
        if should_keep_token(group.kind, start, end, skip_ranges) {
            tokens.push(token(group_idx, item_idx, start, end, group));
        }
    }
}

fn token(group: usize, item: usize, start: usize, end: usize, meta: &Group) -> Token {
    let role = if item == 0 {
        TokenRole::Open
    } else if item + 1 == meta.patterns.len() {
        TokenRole::Close
    } else {
        TokenRole::Middle
    };
    Token {
        start,
        end,
        group,
        item,
        role,
        kind: meta.kind,
        linewise: meta.linewise,
    }
}

fn should_keep_token(
    kind: TokenKind,
    start: usize,
    end: usize,
    skip_ranges: &[(usize, usize)],
) -> bool {
    if matches!(kind, TokenKind::Comment | TokenKind::Preprocessor) {
        return true;
    }
    !skip_ranges
        .iter()
        .any(|(range_start, range_end)| start >= *range_start && end <= *range_end)
}

fn skip_ranges(doc: &Document, language_id: Option<&str>) -> Vec<(usize, usize)> {
    let chars = doc.chars();
    let mut ranges = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        match chars[idx] {
            '\'' if language_id == Some("rust")
                && is_rust_lifetime_start(
                    chars.get(idx + 1).copied(),
                    chars.get(idx + 2).copied(),
                ) =>
            {
                idx += 1;
            }
            '"' | '\'' => {
                let quote = chars[idx];
                let start = idx;
                idx += 1;
                while idx < chars.len() {
                    if chars[idx] == quote && !is_escaped(&chars, idx) {
                        idx += 1;
                        break;
                    }
                    idx += 1;
                }
                ranges.push((start, idx));
            }
            '/' if chars.get(idx + 1) == Some(&'/') => {
                let start = idx;
                idx += 2;
                while idx < chars.len() && chars[idx] != '\n' {
                    idx += 1;
                }
                ranges.push((start, idx));
            }
            _ => idx += 1,
        }
    }
    ranges
}

fn is_escaped(chars: &[char], idx: usize) -> bool {
    let mut slash_count = 0;
    let mut cursor = idx;
    while cursor > 0 {
        cursor -= 1;
        if chars[cursor] != '\\' {
            break;
        }
        slash_count += 1;
    }
    slash_count % 2 == 1
}

fn collect_tag_tokens(doc: &Document, group_base: usize, tokens: &mut Vec<Token>) {
    let Ok(regex) = Regex::new(r"</?([A-Za-z][A-Za-z0-9:_-]*)(?:\s[^<>]*)?>") else {
        return;
    };
    let mut tag_groups = Vec::<String>::new();
    for capture in regex.captures_iter(&doc.text) {
        let Some(full) = capture.get(0) else {
            continue;
        };
        let text = full.as_str();
        if text.ends_with("/>") || text.starts_with("<!") || text.starts_with("<?") {
            continue;
        }
        let Some(name) = capture.get(1).map(|name| name.as_str().to_string()) else {
            continue;
        };
        let group_offset = tag_groups
            .iter()
            .position(|existing| existing == &name)
            .unwrap_or_else(|| {
                tag_groups.push(name);
                tag_groups.len() - 1
            });
        let start = doc.text[..full.start()].chars().count();
        let end = start + text.chars().count();
        let is_close = text.starts_with("</");
        tokens.push(Token {
            start,
            end,
            group: group_base + group_offset,
            item: usize::from(is_close),
            role: if is_close {
                TokenRole::Close
            } else {
                TokenRole::Open
            },
            kind: TokenKind::Tag,
            linewise: false,
        });
    }
}

fn choose_token_on_line<'a>(
    doc: &Document,
    tokens: &'a [Token],
    line: usize,
    cursor_offset: usize,
) -> Option<&'a Token> {
    let (line_start, line_end) = doc.line_bounds(line);
    tokens
        .iter()
        .filter(|token| {
            token.start >= line_start && token.start <= line_end && token.end > cursor_offset
        })
        .min_by_key(|token| {
            (
                !(token.start <= cursor_offset && cursor_offset < token.end),
                token.start.saturating_sub(cursor_offset),
                token.group,
                token.item,
            )
        })
}

fn containing_pair(tokens: &[Token], cursor_offset: usize) -> Option<&Token> {
    tokens
        .iter()
        .filter(|token| token.role == TokenRole::Open)
        .filter_map(|token| {
            let target = matching_token(tokens, token, MatchDirection::Forward)?;
            (token.start <= cursor_offset && cursor_offset < target.end)
                .then_some((token, target.end.saturating_sub(token.start)))
        })
        .min_by_key(|(_, width)| *width)
        .map(|(token, _)| token)
}

fn matching_token<'a>(
    tokens: &'a [Token],
    token: &Token,
    direction: MatchDirection,
) -> Option<&'a Token> {
    let effective_direction = match direction {
        MatchDirection::Forward if token.role == TokenRole::Close => MatchDirection::Backward,
        MatchDirection::Backward if token.role == TokenRole::Open => MatchDirection::Forward,
        direction => direction,
    };

    match effective_direction {
        MatchDirection::Forward => matching_forward(tokens, token),
        MatchDirection::Backward => matching_backward(tokens, token),
    }
}

fn matching_forward<'a>(tokens: &'a [Token], token: &Token) -> Option<&'a Token> {
    let mut depth = 0usize;
    for candidate in tokens
        .iter()
        .filter(|candidate| candidate.group == token.group && candidate.start > token.start)
    {
        match candidate.role {
            TokenRole::Open => depth += 1,
            TokenRole::Middle if depth == 0 => return Some(candidate),
            TokenRole::Middle => {}
            TokenRole::Close if depth == 0 => return Some(candidate),
            TokenRole::Close => depth = depth.saturating_sub(1),
        }
    }
    None
}

fn matching_backward<'a>(tokens: &'a [Token], token: &Token) -> Option<&'a Token> {
    let mut depth = 0usize;
    for candidate in tokens
        .iter()
        .rev()
        .filter(|candidate| candidate.group == token.group && candidate.start < token.start)
    {
        match candidate.role {
            TokenRole::Close => depth += 1,
            TokenRole::Middle if depth == 0 => return Some(candidate),
            TokenRole::Middle => {}
            TokenRole::Open if depth == 0 => return Some(candidate),
            TokenRole::Open => depth = depth.saturating_sub(1),
        }
    }
    None
}

fn unmatched_before(tokens: &[Token], cursor_offset: usize) -> Option<&Token> {
    let mut stack = Vec::<&Token>::new();
    for token in tokens.iter().filter(|token| token.start < cursor_offset) {
        match token.role {
            TokenRole::Open => stack.push(token),
            TokenRole::Close => {
                if let Some(pos) = stack.iter().rposition(|open| open.group == token.group) {
                    stack.remove(pos);
                }
            }
            TokenRole::Middle => {}
        }
    }
    stack.pop()
}

fn unmatched_after(tokens: &[Token], cursor_offset: usize) -> Option<&Token> {
    let mut stack = Vec::<&Token>::new();
    for token in tokens
        .iter()
        .rev()
        .filter(|token| token.start > cursor_offset)
    {
        match token.role {
            TokenRole::Close => stack.push(token),
            TokenRole::Open => {
                if let Some(pos) = stack.iter().rposition(|close| close.group == token.group) {
                    stack.remove(pos);
                }
            }
            TokenRole::Middle => {}
        }
    }
    stack.pop()
}

fn motion_for_token(doc: &Document, token: &Token) -> MatchMotion {
    MatchMotion {
        target: doc.position_for_offset(token.start),
        target_end: doc.position_for_offset(token.end),
        kind: if token.linewise {
            MatchKind::Linewise
        } else {
            MatchKind::Charwise
        },
    }
}

fn advance_position(position: TextPosition) -> TextPosition {
    TextPosition::new(position.line, position.character + 1)
}

fn position_le(left: TextPosition, right: TextPosition) -> bool {
    (left.line, left.character) <= (right.line, right.character)
}

#[cfg(test)]
mod bracket_match_tests {
    use super::*;

    fn position(contents: &str, needle: &str, occurrence: usize) -> TextPosition {
        let byte = contents.match_indices(needle).nth(occurrence).unwrap().0;
        let line = contents[..byte]
            .chars()
            .filter(|character| *character == '\n')
            .count();
        let character = contents[..byte]
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count();
        TextPosition::new(line, character)
    }

    #[test]
    fn configured_brackets_match_nested_pairs_in_both_directions() {
        let contents = "fn outer() {\n    let value = [({})];\n}";
        let buffer = Buffer::new(None, contents.to_string());
        let config = MatchitConfig::default();
        let mut cache = None;

        for (open, close, open_occurrence, close_occurrence) in [
            ("{", "}", 0, 1),
            ("[", "]", 0, 0),
            ("(", ")", 1, 1),
            ("{", "}", 1, 0),
        ] {
            let opener = position(contents, open, open_occurrence);
            let closer = position(contents, close, close_occurrence);
            assert_eq!(
                BracketMatchCache::matching_position(&mut cache, &buffer, opener, &config, None),
                Some(closer)
            );
            assert_eq!(
                BracketMatchCache::matching_position(&mut cache, &buffer, closer, &config, None),
                Some(opener)
            );
        }
    }

    #[test]
    fn bracket_matching_ignores_strings_and_comments() {
        let contents = "{ \"}\" '\\'' // }\n /* } */ [ ] }";
        let buffer = Buffer::new(None, contents.to_string());
        let config = MatchitConfig::default();
        let mut cache = None;
        let opener = position(contents, "{", 0);
        let closer = position(contents, "}", 3);

        assert_eq!(
            BracketMatchCache::matching_position(&mut cache, &buffer, opener, &config, None),
            Some(closer)
        );
        for ignored in 0..3 {
            assert_eq!(
                BracketMatchCache::matching_position(
                    &mut cache,
                    &buffer,
                    position(contents, "}", ignored),
                    &config,
                    None,
                ),
                None
            );
        }
    }

    #[test]
    fn bracket_matching_requires_a_delimiter_under_the_cursor() {
        let contents = "value (nested)";
        let buffer = Buffer::new(None, contents.to_string());
        let config = MatchitConfig::default();
        let mut cache = None;

        assert_eq!(
            BracketMatchCache::matching_position(
                &mut cache,
                &buffer,
                TextPosition::new(0, 0),
                &config,
                None,
            ),
            None
        );
        assert!(
            cache.is_none(),
            "ordinary cursor motion must not index the buffer"
        );
    }

    #[test]
    fn bracket_matching_is_independent_of_advanced_matchit_navigation() {
        let buffer = Buffer::new(None, "()".to_string());
        let config = MatchitConfig {
            enabled: false,
            ..MatchitConfig::default()
        };
        let mut cache = None;

        assert_eq!(
            BracketMatchCache::matching_position(
                &mut cache,
                &buffer,
                TextPosition::new(0, 0),
                &config,
                None,
            ),
            Some(TextPosition::new(0, 1))
        );
    }

    #[test]
    fn bracket_matching_rebuilds_after_the_buffer_changes() {
        let mut buffer = Buffer::new(None, "()".to_string());
        let config = MatchitConfig::default();
        let mut cache = None;

        assert_eq!(
            BracketMatchCache::matching_position(
                &mut cache,
                &buffer,
                TextPosition::new(0, 0),
                &config,
                None,
            ),
            Some(TextPosition::new(0, 1))
        );
        buffer.set(0, "(())".to_string());
        assert_eq!(
            BracketMatchCache::matching_position(
                &mut cache,
                &buffer,
                TextPosition::new(0, 0),
                &config,
                None,
            ),
            Some(TextPosition::new(0, 3))
        );
    }

    #[test]
    fn rust_lifetimes_do_not_hide_later_matching_brackets() {
        let contents = "fn borrow<'value>(text: &str) { text.len() }";
        let buffer = Buffer::new(Some("borrow.rs".to_string()), contents.to_string());
        let config = MatchitConfig::default();
        let mut cache = None;

        assert_eq!(
            BracketMatchCache::matching_position(
                &mut cache,
                &buffer,
                position(contents, "{", 0),
                &config,
                Some("rust"),
            ),
            Some(position(contents, "}", 0))
        );
    }

    #[test]
    fn changing_language_rebuilds_the_bracket_cache_without_an_edit() {
        let contents = "fn borrow<'value>(text: &str) { text.len() }";
        let buffer = Buffer::new(Some("borrow.txt".to_string()), contents.to_string());
        let config = MatchitConfig::default();
        let mut cache = None;
        let opener = position(contents, "{", 0);
        assert_eq!(
            BracketMatchCache::matching_position(&mut cache, &buffer, opener, &config, None),
            None
        );
        assert_eq!(
            BracketMatchCache::matching_position(
                &mut cache,
                &buffer,
                opener,
                &config,
                Some("rust")
            ),
            Some(position(contents, "}", 0))
        );
    }

    #[test]
    fn rust_percent_motion_matches_methods_with_lifetimes() {
        for signature in [
            "fn update(&mut self, d: &mut DrawHandle<'_>)",
            "fn borrow<'value>(text: &'value str) -> &'value str",
            "fn permanent(text: &'static str)",
            "fn unicode<'é>(text: &'é str) -> &'é str",
        ] {
            let contents = format!("{signature} {{\n    let values = [1, 2];\n}}");
            let config = MatchitConfig::default();
            for (open, close) in [("{", "}"), ("[", "]"), ("(", ")")] {
                let opener = position(&contents, open, 0);
                let closer = position(&contents, close, 0);
                for direction in [MatchDirection::Forward, MatchDirection::Backward] {
                    for (start, expected) in [(opener, closer), (closer, opener)] {
                        assert_eq!(
                            find_motion(&contents, start, Some("rust"), &config, direction)
                                .map(|motion| motion.target),
                            Some(expected),
                            "{signature}: {open}{close} {direction:?} from {start:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn rust_percent_motion_preserves_quoted_literals() {
        for literal in [
            "'a'",
            "'_'",
            "'é'",
            "']'",
            "b']'",
            r"'\''",
            r"'\u{5d}'",
            r#""text ']""#,
        ] {
            let contents = format!("[{literal}]");
            let config = MatchitConfig::default();
            assert_eq!(
                find_motion(
                    &contents,
                    position(&contents, "[", 0),
                    Some("rust"),
                    &config,
                    MatchDirection::Forward,
                )
                .map(|motion| motion.target),
                Some(TextPosition::new(0, contents.chars().count() - 1)),
                "literal: {literal}"
            );
        }
    }

    #[test]
    fn non_rust_percent_motion_preserves_single_quoted_strings() {
        let contents = "['word ] text']";
        for language in [None, Some("python"), Some("javascript"), Some("bash")] {
            assert_eq!(
                find_motion(
                    contents,
                    position(contents, "[", 0),
                    language,
                    &MatchitConfig::default(),
                    MatchDirection::Forward,
                )
                .map(|motion| motion.target),
                Some(position(contents, "]", 1)),
                "language: {language:?}"
            );
        }
    }

    #[test]
    fn rust_lifetimes_preserve_unmatched_and_around_motions() {
        let contents = "fn update(d: &mut DrawHandle<'_>) {\n    work();\n}";
        let config = MatchitConfig::default();
        let cursor = position(contents, "work", 0);
        let opener = position(contents, "{", 0);
        let closer = position(contents, "}", 0);
        for (direction, expected) in [
            (MatchDirection::Backward, opener),
            (MatchDirection::Forward, closer),
        ] {
            assert_eq!(
                find_unmatched_group(contents, cursor, Some("rust"), &config, direction)
                    .map(|motion| motion.target),
                Some(expected)
            );
        }
        assert_eq!(
            select_around(contents, cursor, Some("rust"), &config),
            Some(TextRange::new(opener, advance_position(closer)))
        );
    }

    #[test]
    fn rust_loop_labels_do_not_hide_matching_braces() {
        let contents = "fn run() { 'outer: loop { break 'outer; } }";
        let config = MatchitConfig::default();
        for (open_occurrence, close_occurrence) in [(0, 1), (1, 0)] {
            assert_eq!(
                find_motion(
                    contents,
                    position(contents, "{", open_occurrence),
                    Some("rust"),
                    &config,
                    MatchDirection::Forward,
                )
                .map(|motion| motion.target),
                Some(position(contents, "}", close_occurrence))
            );
        }
    }
}
