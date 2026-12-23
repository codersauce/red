; functions and tests
[
  (fn_item)
  (test_item)
] @function.outer

(fn_item
  body: (block
    .
    "{"
    _+ @function.inner
    "}"))

(test_item
  body: (block
    .
    "{"
    _+ @function.inner
    "}"))

; types and the items that group functions
[
  (struct_item)
  (enum_item)
  (trait_item)
  (impl_item)
  (service_item)
  (layer_item)
] @class.outer

; calls
[
  (call_expr)
  (generic_call_expr)
] @call.outer

; comments
[
  (line_comment)
  (doc_comment)
] @comment.outer

; parameters
(parameters
  "," @parameter.outer
  .
  (parameter) @parameter.inner @parameter.outer)

(parameters
  .
  (parameter) @parameter.inner @parameter.outer
  .
  ","? @parameter.outer)
