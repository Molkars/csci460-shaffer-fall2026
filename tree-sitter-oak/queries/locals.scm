; Scopes and definitions for oak.
[
  (source_file)
  (asm_declaration)
] @local.scope

(const_declaration name: (identifier) @local.definition.constant)
(static_declaration name: (identifier) @local.definition.var)
(union_declaration name: (identifier) @local.definition.type)
(struct_declaration name: (identifier) @local.definition.type)
(fn_declaration name: (identifier) @local.definition.function)
(asm_declaration name: (identifier) @local.definition.macro)
(parameter name: (identifier) @local.definition.parameter)

(identifier) @local.reference
