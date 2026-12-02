//! Conservative, lossless-line Husk formatting.

use husk_lexer::{Lexer, TokenKind};

/// Reindent brace-delimited source and remove trailing horizontal whitespace.
///
/// Token text and comments are otherwise preserved. This intentionally small
/// formatter is safe for recovered syntax and is idempotent.
#[must_use]
pub fn format_source(source: &str, indent_width: usize) -> String {
    let indent_width = indent_width.clamp(1, 16);
    let mut tokens = Lexer::new(source).peekable();
    let mut output = String::with_capacity(source.len().saturating_add(1));
    let mut depth = 0usize;
    let mut start = 0;
    let mut follows_js = false;
    let mut opaque_end = 0;

    for line in source.split_inclusive('\n') {
        let end = start + line.len();
        let closes = tokens
            .peek()
            .is_some_and(|t| t.span.range.start < end && t.kind == TokenKind::RBrace);
        let indentation = depth.saturating_sub(usize::from(closes));
        let mut preserve = opaque_end > start;
        while let Some(token) = tokens.next_if(|t| t.span.range.start < end) {
            if token.span.range.start < opaque_end {
                continue;
            }
            match token.kind {
                TokenKind::LBrace if follows_js => {
                    opaque_end = husk_lexer::javascript_body_end(source, token.span.range.end)
                        .unwrap_or(source.len())
                        + 1;
                }
                TokenKind::StringLiteral(_) => {
                    opaque_end =
                        token.span.range.end + usize::from(token.is_unterminated_string(source));
                }
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth = depth.saturating_sub(1),
                _ => {}
            }
            follows_js = token.kind == TokenKind::Keyword(husk_lexer::Keyword::Js);
            preserve |= opaque_end > end;
        }
        if preserve {
            output.push_str(line);
        } else {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("#!") {
                output.extend(std::iter::repeat_n(' ', indentation * indent_width));
            }
            output.push_str(trimmed);
            if line.ends_with('\n') {
                output.push('\n');
            }
        }
        start = end;
    }
    if !source.is_empty() && !output.ends_with('\n') && opaque_end <= source.len() {
        output.push('\n');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_keeps_literal_contents_and_raw_js_lines_exact() {
        let literals =
            "let s = \"a  \r\n  b\n\nc\";\njs { return 'https://example.test/{';\n  }  \n";
        let before = format!("fn f() {{\n{literals}next();   \n}}\n");
        let expected = format!("fn f() {{\n{literals}    next();\n}}\n");
        assert_eq!(format_source(&before, 4), expected);
        assert_eq!(format_source(&expected, 4), expected);
        assert_eq!(format_source("\"partial   ", 4), "\"partial   ");
    }

    #[test]
    fn formatting_is_idempotent_and_preserves_comments_and_strings() {
        let source = "fn main() {\nlet text = \"}\";   \n// keep me\nif true {\ntext;\n}\n}\n";
        let expected = "fn main() {\n    let text = \"}\";\n    // keep me\n    if true {\n        text;\n    }\n}\n";
        let formatted = format_source(source, 4);

        assert_eq!(formatted, expected);
        assert_eq!(format_source(&formatted, 4), expected);
    }
}
