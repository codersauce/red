; Blood highlighting from codersauce/red-language-packs (blood/v0.1.0).
; Adapted from anomalyco/tree-sitter-blood. MIT license, see licenses/tree-sitter-blood-MIT.txt.
;;; Comments — `//` line comments and `///` doc comments (no `/* */`).
(doc_comment) @comment.documentation
(line_comment) @comment
(shebang) @comment

;;; Strings
(string) @string
(raw_string) @string
(block_string) @string
(bytes_string) @string
(c_string) @string
(escape_sequence) @string.escape
(string_dollar) @string.escape
(interpolation_name) @variable
(char) @string

;;; Numbers and booleans
(number) @number
(boolean) @constant.builtin.boolean

;;; Visibility & keywords
(visibility) @keyword

[
  "namespace"
  "struct"
  "enum"
  "const"
  "test"
  "prop"
  "trait"
  "impl"
  "type"
  "service"
  "shareable"
  "extern"
  "default"
  "layer"
  "bundle"
  "linear"
  "dyn"
  "requires"
  "ensures"
  "needs"
  "fails"
  "where"
  "let"
  "mut"
  "move"
  "view"
  "is"
  "in"
  "from"
  "catch"
  "provide"
  "defer"
  "errdefer"
] @keyword

"fn" @keyword.function
["if" "else" "match"] @keyword.conditional
["loop" "while" "for"] @keyword.repeat
(namespace_item [(identifier) (raw_identifier)] @namespace)

[
  "continue"
  "return"
  "break"
  "try"
  "assert"
  "fail"
  "scope"
  "fork"
  "all"
  "race"
  "race_ok"
  "with_timeout"
] @keyword

(self) @variable.builtin
(self_type) @type.builtin

;;; Raw identifiers (`r#fn`, `r#requires`, `r#test`); placed before role-specific
;;; captures so type paths, declarations, and fields retain their role color.
(raw_identifier) @variable

;;; Declarations
[
  (struct_item name: [(identifier) (raw_identifier)] @type)
  (enum_item name: [(identifier) (raw_identifier)] @type)
  (trait_item name: [(identifier) (raw_identifier)] @type)
  (type_item name: [(identifier) (raw_identifier)] @type)
  (service_item name: [(identifier) (raw_identifier)] @type)
  (bundle_item name: [(identifier) (raw_identifier)] @type)
  (layer_item name: [(identifier) (raw_identifier)] @type)
]
(const_item name: [(identifier) (raw_identifier)] @constant)

;;; Types and effect clauses
(needs_clause (brace_list [(identifier) (raw_identifier)] @type))
(fails_clause (brace_list [(identifier) (raw_identifier)] @type))
(fails_clause (path) @type)
; `provide { app.Host } { … }`. A lowercase name in the list is a variable.
((provide_expr (primary (path) @type))
  (#match? @type "(^|\\.)[A-Z][A-Za-z0-9_]*$"))
(type_path) @type
(type_parameter name: [(identifier) (raw_identifier)] @type)
(scalar_type) @type.builtin
((type_segment (identifier) @type.builtin)
  (#any-of? @type.builtin "simd" "buf"))

;;; Bindings, members, fields and parameters
(let_statement pattern: (primary (path (path_segment [(identifier) (raw_identifier)] @variable))))
(member_expr property: [(identifier) (raw_identifier)] @property)
(field name: [(identifier) (raw_identifier)] @property)
(field_initializer name: [(identifier) (raw_identifier)] @property)
(parameter name: [(identifier) (raw_identifier)] @variable.parameter)
(closure_parameter name: [(identifier) (raw_identifier)] @variable.parameter)
(block_params name: [(identifier) (raw_identifier)] @variable.parameter)

;;; Functions
(fn_item name: [(identifier) (raw_identifier)] @function)
(call_expr
  function: (primary (path (path_segment [(identifier) (raw_identifier)] @function.call) .)))
(call_expr
  function: (member_expr property: [(identifier) (raw_identifier)] @function.call))
(generic_call_expr
  function: (primary (path (path_segment [(identifier) (raw_identifier)] @function.call) .)))
(generic_call_expr
  function: (member_expr property: [(identifier) (raw_identifier)] @function.call))

;;; Constructors and variants
(construct_expr
  (path (path_segment [(identifier) (raw_identifier)] @constructor) .))
(construct_expr
  (member_expr property: [(identifier) (raw_identifier)] @constructor))
(implicit_variant) @constructor
(manifest_item ["Package" "Workspace"] @constructor)
(variant name: [(identifier) (raw_identifier)] @constructor)

;;; Attributes and pins
(attribute) @attribute
(pin) @attribute

;;; Quote holes and splices
(dollar_hole) @string.special.symbol
(quote_open) @keyword

;;; Operators
[
  "+"
  "-"
  "*"
  "/"
  "%"
  "&"
  "|"
  "^"
  "!"
  "~"
  ".."
  "..="
  "..."
  "->"
  "=>"
  "=="
  "!="
  "<="
  ">="
  "<<"
  ">>"
  "&&"
  "||"
  "??"
  "+="
  "-="
  "*="
  "/="
  "%="
  "&="
  "|="
  "^="
  "<<="
  ">>="
  "="
  "<"
  ">"
  "?"
] @operator

;;; Punctuation
["(" ")" "[" "]" "{" "}"] @punctuation.bracket
["," ";" ":" "::" "."] @punctuation.delimiter
