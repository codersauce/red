; Python refinements from codersauce/red-language-packs (python/v0.3.0).
; Copyright (c) 2026 Codersauce. MIT license, see LICENSE.

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

[
  ","
  ":"
  "."
  ";"
] @punctuation.delimiter

(function_definition
  "def" @keyword.function)

(import_statement
  "import" @keyword.import)

(import_from_statement
  [
    "from"
    "import"
  ] @keyword.import)

[
  "async"
  "await"
] @keyword.coroutine

(parameters
  (identifier) @variable.parameter)

(call
  function: (identifier) @function.call)

(call
  function: (attribute
    attribute: (identifier) @function.method.call))

(attribute
  attribute: (identifier) @variable.member)

((identifier) @type.builtin
  (#match? @type.builtin "^(bool|bytearray|bytes|complex|dict|float|frozenset|int|list|memoryview|object|range|set|slice|str|tuple|type)$"))

(escape_sequence) @string.escape
