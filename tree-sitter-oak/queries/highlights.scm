; Highlights for oak.
; Instruction mnemonics inside asm blocks are captured as @keyword.operator.

(comment) @comment

; Fallbacks first: neovim gives later patterns priority, so everything below
; overrides these.
(identifier) @variable

; ALL_CAPS names are constants
((identifier) @constant
  (#match? @constant "^[A-Z_][A-Z0-9_]*$"))

; `null`: the zero pointer
((identifier) @constant.builtin
  (#eq? @constant.builtin "null"))

; ---- literals ----
(integer) @number
(string) @string
(escape_sequence) @string.escape
(register) @variable.builtin

; ---- types ----
(type) @type
((type) @type.builtin
  (#any-of? @type.builtin "int" "str" "reg" "mem" "addr" "any" "u8" "u16" "u32" "opaque"))
(pointer_keyword) @type.builtin

; ---- keywords ----
[
  "const"
  "static"
  "union"
  "struct"
] @keyword

[
  "fn"
  "asm"
] @keyword.function

[
  "if"
  "else"
  "match"
] @keyword.conditional

(default_pattern) @constant.builtin

[
  "loop"
  "while"
  "for"
] @keyword.repeat

(break_statement) @keyword.repeat
(continue_statement) @keyword.repeat

(return_statement "return" @keyword.return)

"let" @keyword
"deref" @keyword
"as" @keyword
(let_statement name: (identifier) @variable)
["+=" "-=" "*=" "|=" "&=" "^=" "<<=" ">>="] @operator

"report" @function.builtin

; ---- declarations ----
(const_declaration name: (identifier) @constant)
(static_declaration name: (identifier) @constant)
(union_declaration name: (identifier) @type)
(union_field name: (identifier) @variable.member)
(struct_declaration name: (identifier) @type)
(struct_field name: (identifier) @variable.member)
(fn_declaration name: (identifier) @function)
(asm_declaration name: (identifier) @function.macro)
(fn_declaration modifier: (string) @attribute)

(parameter name: (identifier) @variable.parameter)

; ---- asm ----
(instruction mnemonic: (identifier) @keyword.operator)

(macro_call
  name: (identifier) @function.macro
  "!" @function.macro)

(macro_expression
  name: (identifier) @function.macro
  "!" @function.macro)

"align" @keyword

(address_of
  "@" @operator
  name: (identifier) @constant)

; ---- expressions ----
(call_expression function: (identifier) @function.call)
(call_expression function: (field_expression field: (identifier) @function.call))
(field_expression field: (identifier) @property)
(field_expression field: (property) @constant.builtin)
(struct_literal type: (identifier) @type)
(field_initializer name: (identifier) @property)

[
  "+" "-" "*" "/" "%"
  "&" "|" "^" "~" "!"
  "<<" ">>"
  "==" "!=" "<" "<=" ">" ">="
  "&&" "||"
  "="
  "=>"
  ".."
  "..="
] @operator

[ "(" ")" "[" "]" "{" "}" ] @punctuation.bracket
[ "," ":" ";" "." ] @punctuation.delimiter
