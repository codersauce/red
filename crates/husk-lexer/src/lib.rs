//! Lexical analysis: convert source text into a stream of tokens.

use std::ops::Range;

// ============================================================================
// Trivia (for formatter support)
// ============================================================================

/// Trivia represents non-semantic content: whitespace and comments.
/// Used by the formatter to preserve comments and intentional blank lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trivia {
    /// Horizontal whitespace (spaces and tabs)
    Whitespace(String),
    /// Line endings (\n or \r\n) - tracked separately for blank line detection
    Newline(String),
    /// Line comment including the `//` prefix
    LineComment(String),
}

impl Trivia {
    /// Returns true if this trivia is a newline
    pub fn is_newline(&self) -> bool {
        matches!(self, Trivia::Newline(_))
    }

    /// Returns true if this trivia is a line comment
    pub fn is_comment(&self) -> bool {
        matches!(self, Trivia::LineComment(_))
    }

    /// Returns true if this trivia is a documentation comment (starts with `/// `).
    pub fn is_doc_comment(&self) -> bool {
        matches!(self, Trivia::LineComment(s) if s.starts_with("/// "))
    }

    /// Extract doc content from a doc comment, removing the `/// ` prefix.
    /// Returns None if this is not a doc comment.
    pub fn doc_content(&self) -> Option<&str> {
        match self {
            Trivia::LineComment(s) if s.starts_with("/// ") => Some(&s[4..]),
            _ => None,
        }
    }
}

// Preserve completion ordering independently of the public enum discriminants.
macro_rules! keywords {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// All reserved spellings, in completion order.
        pub const KEYWORDS: &[&str] = &[$(Keyword::$variant.spelling()),*];

        impl Keyword {
            const fn spelling(self) -> &'static str {
                match self {
                    $(Self::$variant => $name),*
                }
            }

            fn from_name(name:&str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

keywords! {
    As => "as",
    Pub => "pub",
    Use => "use",
    Fn => "fn",
    Let => "let",
    Mod => "mod",
    Mut => "mut",
    Struct => "struct",
    Enum => "enum",
    Type => "type",
    Extern => "extern",
    If => "if",
    Else => "else",
    While => "while",
    Loop => "loop",
    Match => "match",
    Return => "return",
    True => "true",
    False => "false",
    Break => "break",
    Continue => "continue",
    Trait => "trait",
    Impl => "impl",
    For => "for",
    SelfType => "Self",
    Static => "static",
    Const => "const",
    In => "in",
    Global => "global",
    Js => "js",
}

/// Check if a string is a Husk reserved keyword.
pub fn is_keyword(name: &str) -> bool {
    Keyword::from_name(name).is_some()
}

fn identifier_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// Characters accepted after the leading ASCII letter or underscore.
pub fn identifier_continuation(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether the lexer accepts the complete spelling as an identifier.
pub fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(identifier_start)
        && chars.all(identifier_continuation)
        && !is_keyword(name)
}

/// A span in the source file, represented as a byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { range: start..end }
    }
}

/// Language keywords (subset for the MVP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    As,
    Pub,
    Use,
    Fn,
    Let,
    Mut,
    Mod,
    Struct,
    Enum,
    Type,
    Extern,
    If,
    Else,
    While,
    Loop,
    Match,
    Return,
    True,
    False,
    Break,
    Continue,
    Trait,
    Impl,
    For,
    In,
    SelfType, // `Self` keyword (capital S)
    Static,
    Const, // `const` keyword for extern constants
    Global,
    Js, // `js` keyword for embedded JavaScript blocks
}

/// Token kinds produced by the lexer.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    IntLiteral(String),
    FloatLiteral(String),
    StringLiteral(String),
    Keyword(Keyword),
    // Punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    Comma,
    Colon,
    ColonColon,
    Semicolon,
    Dot,
    DotDot,   // ..  (exclusive range)
    DotDotEq, // ..= (inclusive range)
    Arrow,    // ->
    FatArrow, // =>
    Eq,       // =
    EqEq,     // ==
    Bang,     // !
    BangEq,   // !=
    Question, // ? (try operator)
    Lt,       // <
    Gt,       // >
    Le,       // <=
    Ge,       // >=
    AndAnd,   // &&
    Amp,      // & (single ampersand for references/self receivers)
    OrOr,     // ||
    Pipe,     // | (single pipe for closures)
    Plus,
    PlusEq, // +=
    Minus,
    MinusEq, // -=
    Star,
    Slash,
    Percent,   // %
    PercentEq, // %=
    // Attribute-related tokens
    Hash,     // #
    LBracket, // [
    RBracket, // ]
    // End of input
    Eof,
}

/// A token with its kind, source span, and associated trivia.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// Trivia (whitespace, newlines, comments) that appears before this token
    pub leading_trivia: Vec<Trivia>,
    /// Trivia that appears after this token on the same line (typically trailing comments)
    pub trailing_trivia: Vec<Trivia>,
}

impl Token {
    /// The historical token encoding also uses Eof for an unsupported
    /// character. Only the empty sentinel terminates the input.
    pub fn is_eof(&self) -> bool {
        self.kind == TokenKind::Eof && self.span.range.is_empty()
    }

    /// The lexer keeps partial literals for highlighting and editor recovery.
    pub fn is_unterminated_string(&self, source: &str) -> bool {
        if !matches!(self.kind, TokenKind::StringLiteral(_)) || self.span.range.end != source.len()
        {
            return false;
        }
        let Some(content) = source
            .get(self.span.range.clone())
            .and_then(|s| s.strip_prefix('"'))
            .and_then(|s| s.strip_suffix('"'))
        else {
            return true;
        };
        content.bytes().rev().take_while(|c| *c == b'\\').count() % 2 != 0
    }

    /// Create a new token with no trivia (for backwards compatibility)
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self {
            kind,
            span,
            leading_trivia: Vec::new(),
            trailing_trivia: Vec::new(),
        }
    }

    /// Create a new token with trivia
    pub fn with_trivia(
        kind: TokenKind,
        span: Span,
        leading_trivia: Vec<Trivia>,
        trailing_trivia: Vec<Trivia>,
    ) -> Self {
        Self {
            kind,
            span,
            leading_trivia,
            trailing_trivia,
        }
    }

    /// Returns true if this token has any leading comments
    pub fn has_leading_comments(&self) -> bool {
        self.leading_trivia.iter().any(|t| t.is_comment())
    }

    /// Returns true if this token has a trailing comment
    pub fn has_trailing_comment(&self) -> bool {
        self.trailing_trivia.iter().any(|t| t.is_comment())
    }

    /// Count consecutive newlines in leading trivia (for blank line detection)
    pub fn leading_blank_lines(&self) -> usize {
        let newline_count = self
            .leading_trivia
            .iter()
            .filter(|t| t.is_newline())
            .count();
        // 2 newlines = 1 blank line, 3 newlines = 2 blank lines, etc.
        newline_count.saturating_sub(1)
    }
}

/// Decode a single scalar from a literal, keeping its original byte range.
/// The iterator starts just after the opening quote and consumes the closing quote.
fn decoded_char(chars: &mut std::str::CharIndices<'_>) -> Option<(Range<usize>, char)> {
    let (start, ch) = chars.next()?;
    let value = match ch {
        '"' => return None,
        '\\' => {
            let (_, escape) = chars.clone().next()?;
            let decoded = match escape {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                '\\' | '"' => escape,
                // Preserve both characters of an unrecognized escape.
                _ => return Some((start..chars.offset(), ch)),
            };
            chars.next();
            decoded
        }
        other => other,
    };
    Some((start..chars.offset(), value))
}

/// Iterates over decoded scalars with offsets into a quoted string token.
/// Used for source spans inside format strings.
pub fn string_literal_chars(literal: &str) -> impl Iterator<Item = (Range<usize>, char)> + '_ {
    let mut chars = literal.char_indices();
    chars.next();
    std::iter::from_fn(move || decoded_char(&mut chars)).fuse()
}

/// State machine for parsing JavaScript content with proper handling of
/// strings, comments, and nested braces.
#[derive(Debug, Clone, Copy)]
enum JsParseState {
    Normal,
    InSingleQuoteString,
    InDoubleQuoteString,
    InTemplateString { template_depth: usize },
    InSingleLineComment,
    InMultiLineComment,
}

/// Locate the closing brace of a legacy JavaScript body.
pub fn javascript_body_end(source: &str, content_start: usize) -> Option<usize> {
    use JsParseState::*;

    let mut depth = 1usize; // Already consumed opening {
    let mut state = Normal;
    let mut pos = content_start;
    let source_bytes = source.as_bytes();
    let source_len = source_bytes.len();

    while depth > 0 && pos < source_len {
        let ch = source_bytes[pos] as char;
        let next_ch = if pos + 1 < source_len {
            source_bytes[pos + 1] as char
        } else {
            '\0'
        };

        if matches!(
            state,
            InSingleQuoteString | InDoubleQuoteString | InTemplateString { .. }
        ) && ch == '\\'
        {
            pos += 2;
            continue;
        }
        match state {
            Normal => match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        // Don't include the closing brace
                        break;
                    }
                }
                '"' => state = InDoubleQuoteString,
                '\'' => state = InSingleQuoteString,
                '`' => state = InTemplateString { template_depth: 0 },
                '/' if next_ch == '/' => {
                    state = InSingleLineComment;
                    pos += 1; // skip second /
                }
                '/' if next_ch == '*' => {
                    state = InMultiLineComment;
                    pos += 1; // skip *
                }
                _ => {}
            },
            InDoubleQuoteString => {
                if ch == '"' {
                    state = Normal;
                }
            }
            InSingleQuoteString => {
                if ch == '\'' {
                    state = Normal;
                }
            }
            InTemplateString { template_depth } => match ch {
                '`' => {
                    if template_depth == 0 {
                        state = Normal;
                    }
                }
                '$' if next_ch == '{' => {
                    pos += 1; // skip {
                    state = InTemplateString {
                        template_depth: template_depth + 1,
                    };
                }
                '{' if template_depth > 0 => {
                    state = InTemplateString {
                        template_depth: template_depth + 1,
                    };
                }
                '}' if template_depth > 0 => {
                    state = InTemplateString {
                        template_depth: template_depth - 1,
                    };
                }
                _ => {}
            },
            InSingleLineComment => {
                if ch == '\n' {
                    state = Normal;
                }
            }
            InMultiLineComment => {
                if ch == '*' && next_ch == '/' {
                    pos += 1; // skip /
                    state = Normal;
                }
            }
        }
        pos += 1;
    }

    (depth == 0).then_some(pos)
}

/// Simple lexer over a UTF-8 string.
pub struct Lexer<'src> {
    src: &'src str,
    chars: std::str::CharIndices<'src>,
    finished: bool,
    base: usize,
    js_end: Option<usize>,
    follows_js: bool,
}

impl<'src> Lexer<'src> {
    pub fn new(src: &'src str) -> Self {
        Self {
            src,
            chars: src.char_indices(),
            finished: false,
            base: 0,
            js_end: None,
            follows_js: false,
        }
    }

    fn offset(&self) -> usize {
        self.base + self.chars.offset()
    }

    fn consume(&mut self, ch: char) -> bool {
        if self.chars.as_str().starts_with(ch) {
            self.chars.next();
            true
        } else {
            false
        }
    }

    fn consume_while(&mut self, start: usize, pred: impl Fn(char) -> bool) -> &'src str {
        while self.chars.as_str().starts_with(&pred) {
            self.chars.next();
        }
        &self.src[start..self.offset()]
    }

    // Trailing trivia stops before a newline, which belongs to the next token.
    fn collect_trivia(&mut self, include_newlines: bool) -> Vec<Trivia> {
        let mut trivia = Vec::new();
        while let Some((start, ch)) = self.chars.clone().next() {
            let start = start + self.base;
            let piece = match ch {
                ' ' | '\t' => Trivia::Whitespace(
                    self.consume_while(start, |c| matches!(c, ' ' | '\t'))
                        .into(),
                ),
                '\r' | '\n' if include_newlines => {
                    self.chars.next();
                    if ch == '\r' {
                        self.consume('\n');
                    }
                    Trivia::Newline(self.src[start..self.offset()].into())
                }
                '/' if self.chars.as_str().starts_with("//") => {
                    Trivia::LineComment(self.consume_while(start, |c| c != '\n').into())
                }
                _ => break,
            };
            trivia.push(piece);
        }
        trivia
    }

    fn lex_number(&mut self, start: usize) -> TokenKind {
        let digits = self.consume_while(start, |c| c.is_ascii_digit());
        if matches!(self.chars.as_str().as_bytes(), [b'.', b'0'..=b'9', ..]) {
            self.chars.next();
            TokenKind::FloatLiteral(self.consume_while(start, |c| c.is_ascii_digit()).into())
        } else {
            TokenKind::IntLiteral(digits.into())
        }
    }

    fn lex_ident_or_keyword(&mut self, start: usize) -> TokenKind {
        let text = self.consume_while(start, identifier_continuation);
        match Keyword::from_name(text) {
            Some(keyword) => TokenKind::Keyword(keyword),
            None => TokenKind::Ident(text.to_owned()),
        }
    }

    fn lex_string(&mut self) -> TokenKind {
        let mut value = String::new();
        while let Some((_, ch)) = decoded_char(&mut self.chars) {
            value.push(ch)
        }
        TokenKind::StringLiteral(value)
    }
}

impl<'src> Iterator for Lexer<'src> {
    type Item = Token;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }

        // Collect leading trivia (whitespace, newlines, comments before this token)
        let leading_trivia = self.collect_trivia(true);

        if self.js_end == Some(self.offset()) {
            self.base = self.offset();
            self.chars = self.src[self.base..].char_indices();
            self.js_end = None;
        }

        let (start, ch) = match self.chars.next() {
            Some((start, ch)) => (self.base + start, ch),
            None => {
                let span = Span::new(self.src.len(), self.src.len());
                self.finished = true;
                return Some(Token::with_trivia(
                    TokenKind::Eof,
                    span,
                    leading_trivia,
                    Vec::new(),
                ));
            }
        };

        let kind = match ch {
            c if identifier_start(c) => self.lex_ident_or_keyword(start),
            c if c.is_ascii_digit() => self.lex_number(start),
            '"' => self.lex_string(),
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            ',' => TokenKind::Comma,
            ':' if self.consume(':') => TokenKind::ColonColon,
            ':' => TokenKind::Colon,
            ';' => TokenKind::Semicolon,
            '.' if self.consume('.') => {
                if self.consume('=') {
                    TokenKind::DotDotEq
                } else {
                    TokenKind::DotDot
                }
            }
            '.' => TokenKind::Dot,
            '-' if self.consume('>') => TokenKind::Arrow,
            '-' if self.consume('=') => TokenKind::MinusEq,
            '-' => TokenKind::Minus,
            '=' if self.consume('>') => TokenKind::FatArrow,
            '=' if self.consume('=') => TokenKind::EqEq,
            '=' => TokenKind::Eq,
            '+' if self.consume('=') => TokenKind::PlusEq,
            '+' => TokenKind::Plus,
            '*' => TokenKind::Star,
            '/' => TokenKind::Slash,
            '%' if self.consume('=') => TokenKind::PercentEq,
            '%' => TokenKind::Percent,
            '!' if self.consume('=') => TokenKind::BangEq,
            '!' => TokenKind::Bang,
            '?' => TokenKind::Question,
            '<' if self.consume('=') => TokenKind::Le,
            '<' => TokenKind::Lt,
            '>' if self.consume('=') => TokenKind::Ge,
            '>' => TokenKind::Gt,
            '&' if self.consume('&') => TokenKind::AndAnd,
            '&' => TokenKind::Amp,
            '|' if self.consume('|') => TokenKind::OrOr,
            '|' => TokenKind::Pipe,
            '#' => TokenKind::Hash,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            _ => TokenKind::Eof,
        };
        let span = Span::new(start, self.offset());
        // Keep the token stream inside a raw block, but prevent Husk trivia
        // or quoted text inside it from consuming the following Husk source.
        if kind == TokenKind::LBrace && self.follows_js && self.js_end.is_none() {
            let content_start = self.offset();
            let end = javascript_body_end(self.src, content_start).unwrap_or(self.src.len());
            self.base = content_start;
            self.chars = self.src[content_start..end].char_indices();
            self.js_end = Some(end);
        }
        self.follows_js = kind == TokenKind::Keyword(Keyword::Js);

        // Collect trailing trivia (whitespace and comments on the same line after the token)
        let trailing_trivia = self.collect_trivia(false);

        Some(Token::with_trivia(
            kind,
            span,
            leading_trivia,
            trailing_trivia,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_spans_cover_consumed_utf8_even_for_incomplete_input() {
        for source in ["café", "a猫", "🦀", "\"é", "\"\\猫", "\"", "\"tail\\"] {
            let token = Lexer::new(source).next().unwrap();
            assert_eq!(source.get(token.span.range), Some(source));
        }
    }

    #[test]
    fn test_trivia_leading_whitespace() {
        let src = "   foo";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(matches!(token.kind, TokenKind::Ident(ref s) if s == "foo"));
        assert_eq!(token.leading_trivia.len(), 1);
        assert!(matches!(&token.leading_trivia[0], Trivia::Whitespace(ws) if ws == "   "));
    }

    #[test]
    fn test_trivia_leading_newlines() {
        let src = "\n\nfoo";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(matches!(token.kind, TokenKind::Ident(ref s) if s == "foo"));
        assert_eq!(token.leading_trivia.len(), 2);
        assert!(matches!(&token.leading_trivia[0], Trivia::Newline(nl) if nl == "\n"));
        assert!(matches!(&token.leading_trivia[1], Trivia::Newline(nl) if nl == "\n"));
    }

    #[test]
    fn test_trivia_leading_comment() {
        let src = "// this is a comment\nfoo";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(matches!(token.kind, TokenKind::Ident(ref s) if s == "foo"));
        assert_eq!(token.leading_trivia.len(), 2);
        assert!(
            matches!(&token.leading_trivia[0], Trivia::LineComment(c) if c == "// this is a comment")
        );
        assert!(matches!(&token.leading_trivia[1], Trivia::Newline(nl) if nl == "\n"));
    }

    #[test]
    fn test_trivia_trailing_comment() {
        let src = "foo // trailing\nbar";
        let mut lexer = Lexer::new(src);

        let foo = lexer.next().unwrap();
        assert!(matches!(foo.kind, TokenKind::Ident(ref s) if s == "foo"));
        assert_eq!(foo.trailing_trivia.len(), 2);
        assert!(matches!(&foo.trailing_trivia[0], Trivia::Whitespace(ws) if ws == " "));
        assert!(matches!(&foo.trailing_trivia[1], Trivia::LineComment(c) if c == "// trailing"));

        let bar = lexer.next().unwrap();
        assert!(matches!(bar.kind, TokenKind::Ident(ref s) if s == "bar"));
        assert_eq!(bar.leading_trivia.len(), 1);
        assert!(matches!(&bar.leading_trivia[0], Trivia::Newline(nl) if nl == "\n"));
    }

    #[test]
    fn test_trivia_blank_lines() {
        let src = "\n\n\nfoo";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(matches!(token.kind, TokenKind::Ident(ref s) if s == "foo"));
        // 3 newlines = 2 blank lines
        assert_eq!(token.leading_blank_lines(), 2);
    }

    #[test]
    fn test_trivia_has_leading_comments() {
        let src = "// comment\nfoo";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(token.has_leading_comments());
    }

    #[test]
    fn test_trivia_has_trailing_comment() {
        let src = "foo // comment\n";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(token.has_trailing_comment());
    }

    #[test]
    fn test_trivia_complex_mixed() {
        let src = "  // header comment\n\n  fn main() {}";
        let mut lexer = Lexer::new(src);

        // First token: 'fn'
        let fn_token = lexer.next().unwrap();
        assert!(matches!(fn_token.kind, TokenKind::Keyword(Keyword::Fn)));
        // Leading: whitespace, comment, newline, newline, whitespace
        assert_eq!(fn_token.leading_trivia.len(), 5);
        assert!(matches!(&fn_token.leading_trivia[0], Trivia::Whitespace(_)));
        assert!(matches!(
            &fn_token.leading_trivia[1],
            Trivia::LineComment(_)
        ));
        assert!(matches!(&fn_token.leading_trivia[2], Trivia::Newline(_)));
        assert!(matches!(&fn_token.leading_trivia[3], Trivia::Newline(_)));
        assert!(matches!(&fn_token.leading_trivia[4], Trivia::Whitespace(_)));
    }

    #[test]
    fn test_trivia_no_trivia() {
        let src = "foo";
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();

        assert!(matches!(token.kind, TokenKind::Ident(ref s) if s == "foo"));
        assert!(token.leading_trivia.is_empty());
        assert!(token.trailing_trivia.is_empty());
    }

    #[test]
    fn test_trivia_eof_preserves_trivia() {
        let src = "foo\n// final comment\n";
        let mut lexer = Lexer::new(src);

        let foo = lexer.next().unwrap();
        assert!(matches!(foo.kind, TokenKind::Ident(ref s) if s == "foo"));

        let eof = lexer.next().unwrap();
        assert!(matches!(eof.kind, TokenKind::Eof));
        // EOF should have the trailing comment as leading trivia
        assert!(eof.has_leading_comments());
    }

    #[test]
    fn test_trivia_between_tokens() {
        let src = "a + b";
        let mut lexer = Lexer::new(src);

        let a = lexer.next().unwrap();
        assert!(matches!(a.kind, TokenKind::Ident(ref s) if s == "a"));
        assert_eq!(a.trailing_trivia.len(), 1);
        assert!(matches!(&a.trailing_trivia[0], Trivia::Whitespace(ws) if ws == " "));

        let plus = lexer.next().unwrap();
        assert!(matches!(plus.kind, TokenKind::Plus));
        assert!(plus.leading_trivia.is_empty()); // trailing of 'a' consumed it
        assert_eq!(plus.trailing_trivia.len(), 1);
        assert!(matches!(&plus.trailing_trivia[0], Trivia::Whitespace(ws) if ws == " "));

        let b = lexer.next().unwrap();
        assert!(matches!(b.kind, TokenKind::Ident(ref s) if s == "b"));
        assert!(b.leading_trivia.is_empty()); // trailing of '+' consumed it
    }

    #[test]
    fn test_string_escape_sequences() {
        // Test newline escape
        let src = r#""\n""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "\n"),
            "Expected newline character, got {:?}",
            token.kind
        );

        // Test tab escape
        let src = r#""\t""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "\t"),
            "Expected tab character, got {:?}",
            token.kind
        );

        // Test backslash escape
        let src = r#""\\""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "\\"),
            "Expected backslash character, got {:?}",
            token.kind
        );

        // Test quote escape
        let src = r#""\"""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "\""),
            "Expected quote character, got {:?}",
            token.kind
        );

        // Test carriage return escape
        let src = r#""\r""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "\r"),
            "Expected carriage return character, got {:?}",
            token.kind
        );

        // Test null escape
        let src = r#""\0""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "\0"),
            "Expected null character, got {:?}",
            token.kind
        );

        // Test mixed content with escapes
        let src = r#""hello\nworld""#;
        let mut lexer = Lexer::new(src);
        let token = lexer.next().unwrap();
        assert!(
            matches!(token.kind, TokenKind::StringLiteral(ref s) if s == "hello\nworld"),
            "Expected 'hello\\nworld', got {:?}",
            token.kind
        );
    }
}
