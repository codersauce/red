; Copyright (c) 2026 Codersauce. MIT license, see LICENSE.
; Red-owned indentation rules, query contract v1.
["{" "(" "["] @indent.begin
["}" ")" "]"] @indent.end
[
  (line_comment) (doc_comment) (shebang)
  (string) (raw_string) (block_string) (bytes_string) (c_string) (char)
] @indent.ignore
