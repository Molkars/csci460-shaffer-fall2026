/**
 * tree-sitter grammar for oak.
 *
 * Statements and declarations are line oriented: a newline or `;` ends one.
 * Newlines are produced by the external scanner (src/scanner.c) only where
 * the grammar can use them, so inside `(...)` / `[...]` and after binary
 * operators they are plain whitespace.
 */

const PREC = {
  or: 1,
  and: 2,
  eq: 3,
  cmp: 4,
  bitor: 5,
  bitxor: 6,
  bitand: 7,
  shift: 8,
  add: 9,
  mul: 10,
  cast: 11,
  unary: 12,
  postfix: 13,
};

// Statements are separated by one or more newlines / `;`; the last one may
// be followed directly by the closing brace.
function stmts($, stmt) {
  return [
    repeat($._sep),
    repeat(seq(stmt, repeat1($._sep))),
    optional(stmt),
  ];
}

function commaSep1(rule) {
  return seq(rule, repeat(seq(',', rule)));
}

function commaSep(rule) {
  return optional(commaSep1(rule));
}

module.exports = grammar({
  name: 'oak',

  externals: $ => [$._newline],

  extras: $ => [/[ \t\r\f\v\n]/, $.comment],

  word: $ => $.identifier,

  // these words are never names, even where the grammar would take an identifier
  reserved: {
    global: _ => [
      'loop', 'for', 'while', 'break', 'continue', 'return', 'let', 'match',
      'deref', 'if', 'else', 'const', 'as',
    ],
  },

  conflicts: $ => [[$.arguments, $.parenthesized_expression]],

  rules: {
    source_file: $ => repeat(choice($._sep, $._declaration)),

    _sep: $ => choice($._newline, ';'),

    _declaration: $ => choice(
      $.const_declaration,
      $.static_declaration,
      $.union_declaration,
      $.struct_declaration,
      $.fn_declaration,
      $.asm_declaration,
    ),

    // PAGE_SIZE const = 0x1000
    const_declaration: $ => seq(
      field('name', $.identifier),
      'const',
      optional(field('type', $.type)),
      '=',
      field('value', $._expression),
    ),

    // MEMSIZE static u32 [= expr]   PAGE_TABLE static align(PAGE_SIZE) [1024 Entry]
    static_declaration: $ => seq(
      field('name', $.identifier),
      'static',
      optional($.align_clause),
      field('type', $.type),
      optional(seq('=', field('value', $._expression))),
    ),

    // align(4096)
    align_clause: $ => seq('align', '(', field('alignment', $._expression), ')'),

    // Entry union(u32) { base: 20  _pad: _  present: 1 }   (the block is optional)
    union_declaration: $ => seq(
      field('name', $.identifier),
      'union',
      '(',
      field('type', $.type),
      ')',
      optional(field('body', $.union_body)),
    ),

    // fields end at a comma, a newline or `;`, like struct fields
    union_body: $ => seq(
      '{',
      repeat($._field_sep),
      repeat(seq($.union_field, repeat1($._field_sep))),
      optional($.union_field),
      '}',
    ),

    // `_` as the width is an identifier and means "the remaining bits"
    union_field: $ => seq(
      field('name', $.identifier),
      ':',
      field('width', $._expression),
    ),

    // Pcb struct(512) { ... } makes it exactly 512 bits
    // Pcb struct { pid: u32, sp: u32 \n regs: [4 u32] }
    // fields end at a comma, a newline or `;`
    struct_declaration: $ => seq(
      field('name', $.identifier),
      'struct',
      optional(seq('(', field('size', $._expression), ')')),
      field('body', $.struct_body),
    ),

    struct_body: $ => seq(
      '{',
      repeat($._field_sep),
      repeat(seq($.struct_field, repeat1($._field_sep))),
      optional($.struct_field),
      '}',
    ),

    _field_sep: $ => choice($._sep, ','),

    struct_field: $ => seq(
      field('name', $.identifier),
      ':',
      field('type', $.type),
    ),

    // _entry fn "nude" { ... }, add fn(a: u32, b: u32) u32 "thin" { ... }
    fn_declaration: $ => seq(
      field('name', $.identifier),
      'fn',
      optional(field('parameters', $.parameters)),
      optional(field('return_type', $.type)),
      optional(field('modifier', $.string)),
      field('body', $.block),
    ),

    // halt asm(code) { ... }
    asm_declaration: $ => seq(
      field('name', $.identifier),
      'asm',
      optional(field('parameters', $.parameters)),
      field('body', $.asm_block),
    ),

    parameters: $ => seq('(', commaSep($.parameter), ')'),

    parameter: $ => seq(
      field('name', $.identifier),
      optional(seq(':', field('type', $.type))),
    ),

    // `u8`, an array `[4 u8]` or `[4 ptr u8]`, a pointer `ptr u8`, or a fn
    // pointer `fn(u32, ptr u8) u32` (also as an array element: `[4 fn(u32)]`)
    type: $ => choice(
      alias($.identifier, 'type'),
      seq(alias('ptr', $.pointer_keyword), field('pointee', $.type)),
      $._fn_type,
      seq(
        '[', field('length', $._expression),
        choice(
          field('element', alias($.identifier, 'type')),
          // `[4 ptr T]`: an array of pointers
          seq(alias('ptr', $.pointer_keyword), field('pointee', $.type)),
          $._fn_type,
        ),
        ']',
      ),
    ),

    // the result type is taken whenever one follows, as the compiler's parser does
    _fn_type: $ => prec.right(seq(
      'fn',
      field('parameter_types', $.type_list),
      optional(field('return_type', $.type)),
    )),

    type_list: $ => seq('(', commaSep($.type), ')'),

    // ---- fn bodies ----

    block: $ => seq('{', ...stmts($, $._statement), '}'),

    _statement: $ => choice(
      $.block,
      $.inline_asm,
      $.if_statement,
      $.loop_statement,
      $.while_statement,
      $.for_statement,
      $.for_range_statement,
      $.break_statement,
      $.continue_statement,
      $.return_statement,
      $.let_statement,
      $.match_statement,
      $.macro_call,
      alias($._store_statement, $.assignment),
      $.expression_statement,
    ),

    // TABLE[0] = handler
    _store_statement: $ => seq(
      field('left', $._expression),
      choice('=', '+=', '-=', '*=', '|=', '&=', '^=', '<<=', '>>='),
      field('right', $._expression),
    ),

    inline_asm: $ => seq('asm', $.asm_block),

    expression_statement: $ => $._expression,

    // `const if` is chosen at compile time, a plain `if` when the program runs
    if_statement: $ => prec.right(seq(
      optional('const'),
      'if',
      field('condition', $._condition),
      field('consequence', $.block),
      optional(field('alternative', $.else_clause)),
    )),

    else_clause: $ => seq('else', choice($.if_statement, $.block)),

    // loop { ... }
    loop_statement: $ => seq('loop', field('body', $.block)),

    // while cond { ... }
    while_statement: $ => seq('while', field('condition', $._expression), field('body', $.block)),

    // for i < n { ... }   (runtime; `const for i < 32 { ... }` unrolls)
    for_statement: $ => seq(
      optional('const'),
      'for',
      field('variable', $.identifier),
      '<',
      field('bound', $._expression),
      field('body', $.block),
    ),

    // for i : 0 < n { ... }   (runtime; `<=` also allowed; `const for` unrolls)
    for_range_statement: $ => seq(
      optional('const'),
      'for',
      field('variable', $.identifier),
      ':',
      field('start', $._expression),
      field('operator', choice('<', '<=')),
      field('end', $._expression),
      field('body', $.block),
    ),

    break_statement: _ => 'break',

    continue_statement: _ => 'continue',

    return_statement: $ => prec.right(seq('return', optional($._expression))),

    // let pid = NEXT_PID      let t: ptr [4 Entry] = base | 8
    let_statement: $ => seq(
      'let',
      field('name', $.identifier),
      optional(seq(':', field('type', $.type))),
      '=',
      field('value', $._expression),
    ),

    // match (asm { ctlr $cr }) {      match x + 1 {
    //   0 => handler()                  1..4 => a()   4..=9 => b()
    //   _ => { ... }                    _ => { ... }
    // }
    match_statement: $ => seq(
      'match',
      field('scrutinee', choice($.asm_expression, $._expression)),
      '{',
      ...stmts($, $.match_arm),
      '}',
    ),

    // the value of the block is whatever it leaves in $d0
    asm_expression: $ => seq('asm', $.asm_block),

    match_arm: $ => seq(
      field('pattern', choice($.default_pattern, $.range_pattern, $._expression)),
      '=>',
      field('body', $._statement),
    ),

    default_pattern: _ => '_',

    // `lo..hi` is half-open, `lo..=hi` includes `hi`
    range_pattern: $ => seq(
      field('start', $._expression),
      field('operator', choice('..', '..=')),
      field('end', $._expression),
    ),

    // ---- asm blocks ----

    asm_block: $ => seq('{', ...stmts($, $._asm_statement), '}'),

    _asm_statement: $ => choice(
      $.asm_block,
      $.macro_call,
      $.assignment,
      alias($._asm_if_statement, $.if_statement),
      $.report_statement,
      $.instruction,
    ),

    _asm_if_statement: $ => prec.right(seq(
      'const',
      'if',
      field('condition', $._condition),
      field('consequence', $.asm_block),
      optional(field('alternative', alias($._asm_else_clause, $.else_clause))),
    )),

    _asm_else_clause: $ => seq('else', choice(alias($._asm_else_if, $.if_statement), $.asm_block)),

    // `else if` continues a `const if` chain, so it has no `const` of its own
    _asm_else_if: $ => prec.right(seq(
      'if',
      field('condition', $._condition),
      field('consequence', $.asm_block),
      optional(field('alternative', alias($._asm_else_clause, $.else_clause))),
    )),

    // $sp = $fp   /   [$d0] = 1
    assignment: $ => seq(
      field('left', choice($.register, $.identifier, $.memory)),
      '=',
      field('right', $._expression),
    ),

    // mov $d0, v
    instruction: $ => prec.right(seq(
      field('mnemonic', $.identifier),
      optional(commaSep1(field('operand', $._expression))),
    )),

    // report v "message"
    report_statement: $ => prec.right(seq(
      'report',
      repeat(field('argument', $._expression)),
    )),

    // name!   name!()   name!(a, b)   name! a, b
    macro_call: $ => prec.right(1, seq(
      field('name', $.identifier),
      token.immediate('!'),
      optional(choice(
        prec.dynamic(1, $.arguments),
        commaSep1(field('argument', $._expression)),
      )),
    )),

    // ---- expressions ----

    // TEXT_START!   name!(a, b): a macro used as a value
    macro_expression: $ => prec.right(seq(
      field('name', $.identifier),
      token.immediate('!'),
      optional($.arguments),
    )),

    _condition: $ => choice($._expression, $.type_test),

    type_test: $ => seq(field('value', $._expression), ':', field('type', $.type)),

    _expression: $ => choice(
      $.binary_expression,
      $.unary_expression,
      $.address_of,
      $.reference,
      $.deref_expression,
      $.cast_expression,
      $.call_expression,
      $.field_expression,
      $.index_expression,
      $.memory,
      $.struct_literal,
      $.parenthesized_expression,
      $.macro_expression,
      $.const_block,
      $.register,
      $.identifier,
      $.integer,
      $.string,
    ),

    binary_expression: $ => {
      const table = [
        [PREC.or, '||'],
        [PREC.and, '&&'],
        [PREC.eq, choice('==', '!=')],
        [PREC.cmp, choice('<', '<=', '>', '>=')],
        [PREC.bitor, '|'],
        [PREC.bitxor, '^'],
        [PREC.bitand, '&'],
        [PREC.shift, choice('<<', '>>')],
        [PREC.add, choice('+', '-')],
        [PREC.mul, choice('*', '/', '%')],
      ];
      return choice(...table.map(([p, op]) => prec.left(p, seq(
        field('left', $._expression),
        field('operator', op),
        field('right', $._expression),
      ))));
    },

    // `x as ptr T`, `p as u32`: tighter than any binary operator, looser than
    // the prefix operators and the postfix `.`, `[]` and calls
    cast_expression: $ => prec.left(PREC.cast, seq(
      field('value', $._expression),
      'as',
      field('type', $.type),
    )),

    unary_expression: $ => prec(PREC.unary, seq(
      field('operator', choice('-', '!', '~')),
      field('operand', $._expression),
    )),

    // @MEMSIZE: address of a static
    address_of: $ => prec(PREC.unary, seq('@', field('name', $.identifier))),

    // &KERNEL_PCB.context: pointer to a static, or a field or element of one
    reference: $ => prec(PREC.unary, seq('&', field('place', $._expression))),

    // deref ptr   (also an assignment target: deref ptr = v)
    deref_expression: $ => prec(PREC.unary, seq('deref', field('operand', $._expression))),

    call_expression: $ => prec(PREC.postfix, seq(
      field('function', $._expression),
      field('arguments', $.arguments),
    )),

    arguments: $ => seq('(', commaSep($._expression), ')'),

    field_expression: $ => prec(PREC.postfix, seq(
      field('value', $._expression),
      '.',
      field('field', choice($.identifier, $.property)),
    )),

    // TABLE[0]   (no space before the bracket, unlike a memory operand)
    index_expression: $ => prec(PREC.postfix, seq(
      field('value', $._expression),
      token.immediate('['),
      field('index', $._expression),
      ']',
    )),

    // {: Entry .present = 1, .writable = 1 }
    struct_literal: $ => seq(
      '{', ':',
      field('type', $.identifier),
      optional(','),
      commaSep(field('field', $.field_initializer)),
      optional(','),
      '}',
    ),

    field_initializer: $ => seq(
      '.',
      field('name', $.identifier),
      '=',
      field('value', $._expression),
    ),

    // [$d0]
    memory: $ => seq('[', $._expression, ']'),

    // const { @PAGE_TABLE >> 12 }: evaluated by the compiler or the linker
    const_block: $ => seq('const', '{', field('value', $._expression), '}'),

    // `(asm { ... })` is a value too, as a `match` scrutinee
    parenthesized_expression: $ => seq('(', choice($._expression, $.asm_expression), ')'),

    register: _ => /\$[A-Za-z0-9_]*/,

    // `.$size`: a compile-time property, only valid after a `.`
    property: _ => /\$[A-Za-z_][A-Za-z0-9_]*/,

    identifier: _ => /[A-Za-z_][A-Za-z0-9_]*/,

    integer: _ => token(choice(
      /0[xX][0-9a-fA-F_]+/,
      /0[bB][01_]+/,
      /0[oO][0-7_]+/,
      /[0-9][0-9_]*/,
    )),

    string: $ => seq(
      '"',
      repeat(choice($.string_content, $.escape_sequence)),
      token.immediate('"'),
    ),

    string_content: _ => token.immediate(prec(1, /[^"\\\n]+/)),

    escape_sequence: _ => token.immediate(/\\./),

    comment: _ => token(choice(
      seq('//', /[^\n]*/),
      seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/'),
    )),
  },
});
