#include "tree_sitter/parser.h"

#include <stdbool.h>
#include <stdint.h>

/// External tokens for Blood (matching `compiler/syntax/parse/`):
/// - `STRING_CONTENT`: plain fragment of `"..."`, stopping at `"`, `\`, or `$`
///   (newlines are allowed in ordinary strings per `parse/string/scan.blood`).
///   External so `//` / `///` extras cannot swallow text inside a string.
/// - `RAW_STRING`: `r"..."`, `r#"..."#`, ... with matching `#` counts (verbatim,
///   no escapes or interpolation, newlines allowed).
/// - `NO_NL_LBRACKET`: `[` not preceded by a line break, so a line-leading `[...]`
///   starts a list literal rather than indexing the prior expression.
/// - `NO_NL_LPAREN`: `(` not preceded by a line break, so a line-leading `(...)`
///   starts a tuple/match arm rather than calling the prior expression.
/// - `MEMBER_DOT`: `.` continuing a postfix/path expression, matching
///   `expr_dot_literal_ahead` (`parse/expr.blood`): rejected after a line break
///   when the next token begins with `[A-Z]` or `{` (implicit variant `.Some` or
///   inferred struct `.{ ... }`), and never splitting `..`, `..=`, or `...`.
/// - `NO_POSTFIX_OPEN`: never emitted; valid immediately after contextual
///   prefix keywords (`assert`, `fail`, `try`, `defer`, `errdefer`) so `(` and
///   `[` stay plain literals rather than calling/indexing the keyword as a name.
/// - `NO_DETACHED_DOT`: never emitted; valid immediately after `assert` and
///   `fail` so whitespace-separated `.Variant` / `.{` stays a plain `.` while
///   attached `fail.member` stays a member access (`fail_is_name` in
///   `parse/expr.blood`).
/// - `NO_MEMBER_DOT`: never emitted; valid immediately after `try` so `.Variant`
///   and `.{` always start the `try` operand (`parse_try_kind` in
///   `parse/control.blood`).
/// - `ERROR_SENTINEL`: never emitted; lets the scanner back out cleanly during
///   Tree-sitter error recovery when all `valid_symbols` are enabled.

enum TokenType {
  STRING_CONTENT,
  RAW_STRING,
  NO_NL_LBRACKET,
  NO_NL_LPAREN,
  MEMBER_DOT,
  NO_POSTFIX_OPEN,
  NO_DETACHED_DOT,
  NO_MEMBER_DOT,
  ERROR_SENTINEL,
};

void *tree_sitter_blood_external_scanner_create(void) { return NULL; }

void tree_sitter_blood_external_scanner_destroy(void *payload) {
  (void)payload;
}

unsigned tree_sitter_blood_external_scanner_serialize(void *payload,
                                                      char *buffer) {
  (void)payload;
  (void)buffer;
  return 0;
}

void tree_sitter_blood_external_scanner_deserialize(void *payload,
                                                    const char *buffer,
                                                    unsigned length) {
  (void)payload;
  (void)buffer;
  (void)length;
}

static bool is_newline(int32_t c) { return c == '\n' || c == '\r'; }

static bool is_hspace(int32_t c) {
  return c == ' ' || c == '\t' || c == '\v' || c == '\f' || c == 0xFEFF ||
         c == 0x2060 || c == 0x200B;
}

static bool is_string_stop(int32_t c) {
  return c == '"' || c == '\\' || c == '$';
}

/// Returns the first non-trivia lookahead code point (or 0 at EOF) without
/// advancing `mark_end`.
static int32_t peek_next_token_char(TSLexer *lexer) {
  while (!lexer->eof(lexer)) {
    if (is_hspace(lexer->lookahead) || is_newline(lexer->lookahead)) {
      lexer->advance(lexer, false);
    } else if (lexer->lookahead == '/') {
      lexer->advance(lexer, false);
      if (!lexer->eof(lexer) && lexer->lookahead == '/') {
        while (!lexer->eof(lexer) && !is_newline(lexer->lookahead)) {
          lexer->advance(lexer, false);
        }
      } else {
        return '/';
      }
    } else {
      return lexer->lookahead;
    }
  }
  return 0;
}

bool tree_sitter_blood_external_scanner_scan(void *payload, TSLexer *lexer,
                                             const bool *valid_symbols) {
  (void)payload;
  if (valid_symbols[ERROR_SENTINEL]) return false;

  if (valid_symbols[STRING_CONTENT]) {
    if (lexer->eof(lexer) || is_string_stop(lexer->lookahead)) return false;
    lexer->advance(lexer, false);
    while (!lexer->eof(lexer) && !is_string_stop(lexer->lookahead)) {
      lexer->advance(lexer, false);
    }
    lexer->mark_end(lexer);
    lexer->result_symbol = STRING_CONTENT;
    return true;
  }

  if (!valid_symbols[RAW_STRING] && !valid_symbols[NO_NL_LBRACKET] &&
      !valid_symbols[NO_NL_LPAREN] && !valid_symbols[MEMBER_DOT]) {
    return false;
  }

  bool saw_newline = false;
  bool saw_hspace = false;
  while (!lexer->eof(lexer)) {
    if (is_newline(lexer->lookahead)) {
      saw_newline = true;
      lexer->advance(lexer, true);
    } else if (is_hspace(lexer->lookahead)) {
      saw_hspace = true;
      lexer->advance(lexer, true);
    } else {
      break;
    }
  }
  if (lexer->eof(lexer)) return false;

  if (valid_symbols[RAW_STRING] && lexer->lookahead == 'r') {
    lexer->advance(lexer, false);
    uint32_t hashes = 0;
    while (!lexer->eof(lexer) && lexer->lookahead == '#') {
      if (hashes == UINT32_MAX) return false;
      hashes++;
      lexer->advance(lexer, false);
    }
    if (lexer->eof(lexer) || lexer->lookahead != '"') return false;
    lexer->advance(lexer, false);
    while (!lexer->eof(lexer)) {
      if (lexer->lookahead == '"') {
        lexer->advance(lexer, false);
        uint32_t k = 0;
        while (k < hashes && !lexer->eof(lexer) && lexer->lookahead == '#') {
          k++;
          lexer->advance(lexer, false);
        }
        if (k == hashes) {
          lexer->mark_end(lexer);
          lexer->result_symbol = RAW_STRING;
          return true;
        }
        continue;
      }
      lexer->advance(lexer, false);
    }
    return false;
  }

  if (valid_symbols[NO_NL_LBRACKET] && !valid_symbols[NO_POSTFIX_OPEN] &&
      !saw_newline && lexer->lookahead == '[') {
    lexer->advance(lexer, false);
    lexer->mark_end(lexer);
    lexer->result_symbol = NO_NL_LBRACKET;
    return true;
  }

  if (valid_symbols[NO_NL_LPAREN] && !valid_symbols[NO_POSTFIX_OPEN] &&
      !saw_newline && lexer->lookahead == '(') {
    lexer->advance(lexer, false);
    lexer->mark_end(lexer);
    lexer->result_symbol = NO_NL_LPAREN;
    return true;
  }

  if (valid_symbols[MEMBER_DOT] && !valid_symbols[NO_MEMBER_DOT] &&
      !(valid_symbols[NO_DETACHED_DOT] && saw_hspace) &&
      lexer->lookahead == '.') {
    lexer->advance(lexer, false);
    lexer->mark_end(lexer);
    if (!lexer->eof(lexer) && lexer->lookahead == '.') return false;
    if (saw_newline) {
      int32_t c = peek_next_token_char(lexer);
      if ((c >= 'A' && c <= 'Z') || c == '{') return false;
    }
    lexer->result_symbol = MEMBER_DOT;
    return true;
  }

  return false;
}
