[
  (block)
  (asm_block)
  (struct_body)
  (union_body)
] @indent.begin

(struct_body "}" @indent.end)
(union_body "}" @indent.end)

(block "}" @indent.end)
(asm_block "}" @indent.end)

[ "}" ")" "]" ] @indent.branch

(comment) @indent.ignore
(string) @indent.ignore
