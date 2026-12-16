# Toolchain review

Read-only review of the compiler (`oakc`), the ISA/assembler/emulator (`ash-asm`, `ash-emulator`), the language
server (`oak-lsp`) and `tree-sitter-oak`, written by four review agents on 2026-12-13, after `match`, `loop`/`for`/`break`,
`fn "thin"`, `call`/`ret` and the compare/jump instructions landed, and `memread`/`memwrite` were removed.

Nothing in this file has been fixed yet. Line numbers are from the tree at review time and drift quickly; re-check
before editing. Effort: **S** small, **M** medium, **L** large. Items marked *(from reading)* were not reproduced.

## Test and lint state at review time

| Check | Result |
|---|---|
| `cargo test -p oakc` | 66 pass, 1 fail (`tests::example_file`) |
| `cargo test -p ash-asm -p ash-emulator` | 60 pass, 1 fail (`lang::tests::example_files`) |
| `cargo test -p oak-lsp` | 42 pass |
| `tree-sitter test` | 15 of 15 pass |
| `cargo clippy` | `large_enum_variant` on `AsmStmt` (`ash-asm/src/lang/ast.rs:228`), `useless_format` (`oakc/src/lib.rs:1991`), `collapsible_if` x2 (`oak-lsp/src/analysis.rs:403-404`), needless clone (`oak-lsp/src/analysis.rs:574`) |
| `cargo fmt --check` | fails in several files (see Hygiene) |

Both failing tests read the live `os/os.oak`, which was mid-edit. `just check` fails on clippy and fmt.

## `os/os.oak` at review time (6 errors)

- `call dispatch` in `trap_handler` is not valid in a `nude` fn body (parser: "expected end of line or `;`"), and the
  function is named `dispatch_interrupt`. Write `dispatch_interrupt()`.
- `match (asm { $cr })` is invalid: a bare `$cr` in an asm block must be an assignment. Use `match (asm { ctlr $cr })`.
- The handlers are plain `fn`. Calling a plain `fn` is an error today. They need `fn "thin"`.
- `create_proc`, `alloc_frame` and `syscall_handler` have empty bodies.
- `_ => { debug!  halt! }` on one line does not parse. Two statements need a newline or `;`.

## 1. Fix first: crashes and wrong code

| # | Where | Problem | Fix | Effort |
|---|---|---|---|---|
| 1 | `ash-asm-macros/src/lib.rs:370`, `ash-asm/src/assembler.rs:669-677` | `jumpshort`/`cjumpshort` take a raw `u8` (0..=255). A label becomes its absolute address and nothing computes a PC-relative offset. Flat assemble silently miscompiles (`top: nop; jumpshort top` gives offset 0, a jump to itself). With the `0x1000` base the label is out of range. Negative numbers are rejected, so `-2` must be written `0xFE`. The control-flow test only works because it builds `(-3i8) as u8` by hand. | In `build`, treat a label operand as `(target - insn_addr) / 2`, range -128..=127, with an even-distance check. Or declare the mnemonics numeric-only. Make the field `i8` in the table. | S-M |
| 2 | `oakc/src/lib.rs:940` | `-(1 << 127)` panics ("attempt to negate with overflow"). | `checked_neg` and report "arithmetic overflow". | S |
| 3 | `oakc/src/lib.rs:1191` | `1 << 127` and `3 << 127` silently wrap. `checked_shl` checks only the shift amount. The LSP's `eval` has the same flaw. | Check `(a << b) >> b == a`, or use `checked_mul`. | S |
| 4 | `oakc/src/lib.rs:242,1745` | `MAX_DEPTH` limits depth, not total output. 40 asm fns that each call the next twice produce 2^40 lines (killed for memory). Nested `for` (4096 each) multiplies the same way. | One global cap on output lines or expansion count, with a single "expansion too large" diagnostic. | S |
| 5 | parser | 20,000 nested parens or 5,000 nested braces abort with a stack overflow. | A depth counter in the parser. | S-M |
| 6 | `oakc/src/lib.rs:1926` (`emit`) | Immediates are never range-checked. `add $d0, 5000000000` and `movimm32` of a 128-bit value succeed under `--emit asm`. | Range-check Int in `emit` (-2^31..=u32::MAX), as `mem_const` already does. | S |
| 7 | `ash-emulator/src/lib.rs:457-459` | `mov`/`movimm32`/`add` into `$pc` goes through the normal post-increment: `movimm32 $pc, 0x200` at `0x100` leaves PC at `0x206`. An odd value skips the alignment check until the next fetch. | Forbid PC as a destination in `build`, or route it through `Control::Jump`. Document it. | S |
| 8 | `ash-emulator/src/lib.rs:141-145,160,271-276` | Under paging, `load()` translates only the first byte of `pc+2` and reads 4 bytes physically contiguous, so a 3-word instruction at `page_end-4` reads the wrong frame. Data loads and stores have no alignment check. *(from reading)* | Require 4-aligned data words. Fetch extension words one half-word at a time, each translated. | M |
| 9 | `ash-emulator/src/lib.rs:142,160,368,376,447,458` | Reachable overflow panics from guest values: `pc + 2`, `PC + 6`, `PC + 2`, `CVT + 4*irno`, `PC += 2*size`. | `wrapping_add`, or `checked_add` returning a fault. | S |
| 10 | `ash-asm/src/assembler.rs:572,595`, `binary.rs:149-154` | Four `.zero 0x40000000` lines overflow and panic. `add_section` truncates silently with `as u32`. | `checked_add` with a diagnostic. | S |
| 11 | `ash-asm` assembler `measure` | `.byte 1` then `nop` in `.text` assembles. An odd label is only caught at run time as a fatal "non-aligned" error. | Error when an instruction starts at an odd offset. | S |

## 2. Fix next: whole-file diagnostics and the editing experience

### Compiler
- **`asm_block` stops at its first error** (`oakc/src/lib.rs:1777`), while `fn_block` keeps going. The second bad
  instruction in one `asm {}` is never reported, against the goal of whole-file diagnostics. Mirror `fn_block`'s `ok &=` loop. S.
- **Wrong "unknown instruction" for a shorthand with the wrong operand count** (`:1874-1910`). `mov $d0` falls through the
  `operands.len() == 2` guard and reports "unknown instruction `mov`". S.
- **Errors name the expanded mnemonic** (`:1962-1968`): `add $d0, "x"` says "operand 2 of `add32`". Pass the user's text. S.
- **Calling a plain `fn` gives the wrong message** (`:1281-1302`): "expected a call to an asm function". The better text
  "cannot call fn ... yet" (`:1722`) is only reachable via `h!` inside asm. S.
- **`@X + 4` fails** with "cannot apply Add to addr and int" (`:1176-1225`). `Value::Addr` is sometimes an opaque label and
  sometimes a formatted `"label + N"` string (`:1160-1161`, `:1498`). Add `Addr ± Int` and `Int + Addr` arms producing
  `Value::Addr(format!("{l} + {n}"))`, and print a readable operator name. S-M.
- **Duplicate declarations: the last one wins** in `decls.insert` (`:286`), while fn emission iterates the first. Use
  `entry().or_insert`. S.
- **Errored statics:** `place_of` doesn't check `errored` (`:1600`), so assigning to one emits code. S.
- **`no_such`** (`:1985-1998`): `||` binds looser than `&&`, so a one-letter field `x` suggests names like `len`. Add parentheses. S.
- **Shorthand rules are inconsistent** (`:1872-1910`): `mov/add/sub/eq/ne/lt/le` pick the register or immediate form from
  the operand type. `load`/`store` are plain renames. `nz`/`z` carry no suffix. `add`/`sub` have a 6-bit form, the compares
  don't. `add $d0, -5` takes the wide form. `Value::Mem` is accepted wherever a register is. Design decision: pick one rule,
  e.g. "shorthand = unsized name, form chosen by operand type", and document it.
- **Struct layout:** `Struct.size` uses `saturating_mul/add`, so a huge array saturates at `u32::MAX` instead of erroring.
- **Cleanup:** `statics()` duplicates `array_len` (`:393-412` vs `:840`); `report` in asm duplicates the stack-note code
  (`:1791-1815` vs `:476-484`); `fn assign` has an unused `_span` parameter (`:1477`); `name_span` (`:231`) has a single user.
- **Not a bug:** labels (`.loopN`, `.matchN`) share one counter and users cannot write labels starting with `.`.

### ISA, assembler, emulator
- **Opcode table:** no encoding collisions (verified by hand and by the exhaustive roundtrip test). Free prefixes: `0101`-`0111`
  and `1001`-`1111`. Undefined opcodes and registers 10-13 decode as errors, not interrupts.

  | First-word bits | Instruction | Words |
  |---|---|---|
  | `0000 0000 aaaa bbbb` | Mov32 | 1 |
  | `0000 0001 aaaa bbbb` | Load32 | 1 |
  | `0000 0010 aaaa bbbb` | Store32 | 1 |
  | `0000 0011 aaaa 0000` | MovImm32 | 3 |
  | `0001 0000` / `0001 0001` `aaaa bbbb` | Add32 / Sub32 | 1 |
  | `0001 0100`..`0111` `aaaa bbbb` | Lt32 / Le32 / Ne32 / Eq32 | 1 |
  | `0001 1000 0000 aaaa` / `0001 1000 0001 aaaa` | Nz / Z | 1 |
  | `0010 00aa aaii iiii` / `0010 01aa aaii iiii` | AddImm6 / SubImm6 | 1 |
  | `0011 0000 0000 aaaa` / `0001 aaaa` | AddImm32 / SubImm32 | 3 |
  | `0011 0000 0100`..`0111 aaaa` | LtImm32 / LeImm32 / NeImm32 / EqImm32 | 3 |
  | `0100 0000 iiii iiii` | JumpShort | 1 |
  | `0100 0001 0000 0000` | Jump | 3 |
  | `0100 0010 iiii iiii` | CJumpShort | 1 |
  | `0100 0011 0000 0000` | CJump | 3 |
  | `0100 0100 0000 0000` | Call | 3 |
  | `0100 0101 0000 aaaa` | CallReg | 1 |
  | `0100 0110 0000 0000` | Ret | 1 |
  | `1000 0000 0000 0000` / `0001` / `0010` | Syscall / Debug / Nop | 1 |
  | `1000 0001 0000 cccc` / `0001 cccc` | Ctlr / Ctlw | 1 |
  | `1000 0001 1111 1111` | Iret | 1 |

- **Debug noise:** `println!("{insr:?}")` in `execute()` (`ash-emulator/src/lib.rs:156`) prints every instruction, twice for a
  faulting multi-word instruction. `main.rs:37-45` runs `.expect("should translate to 0x1000")`, an `assert_eq!` and an
  `.expect_err(...)` after every halt, which panic for any program that doesn't set up paging that way. Delete both. S.
- **Privilege matrix** (CPR 0 boot, 1 kernel, 2 user): `ctlw` allowed in 0 and 1 and an AccessViolation in 2. `iret` is
  CPR=1 only. `ctlr` has no check, so user mode can read CDIR, CVT, EPC and CFLAGS. `syscall`, `call`, `ret` and `debug` are
  allowed everywhere. Setting CPR to 3 or more through `ctlw` is a fatal "invalid privilege mode". Restrict or validate.
- **Flags aren't saved by the hardware across an interrupt.** `raise_interrupt` keeps EPC, EPR and CR only. A handler must
  save FLAGS first and restore it last. Your `enter`/`exit` already do. Document it.
- **Double faults:** an interrupt raised while `DisableInterrupts` is set is fatal (`:168-170`), as is a syscall inside a
  handler. Probably intended. Document it.
- **Fatal errors where an interrupt would be better:** undecodable instruction, out-of-range physical reads, misaligned PC
  and jump targets, out-of-range page tables.
- **Doc/behavior mismatches:**
  - The jump doc comments (`ash-asm/src/lib.rs:284-294`) don't say the short offset is a signed i8 word count relative to the
    jump's own address, range -256..+254 bytes, offset 0 loops on itself.
  - `ControlRegister::CVT` doc says the table is physical, but the entry becomes a virtual `PC` under paging.
  - `InterruptInfo::ProtectionFault` mentions W^X, but there is no execute bit. `Access` is only Read or Write.
  - `roundtrip.rs:65-68` says D4 = 7 (it is 5), and the assertion `v > D4 as u16` would still pass if a valid register were
    wrongly rejected. Assert `DataRegister::try_from(v).is_err()` and cover control registers too.
  - The page directory needs 4-byte alignment (`CDIR + 4*i1`) but table pointers are masked to 4 KiB.
  - `check_bounds` says "memory write out of bounds" for reads.
  - A `ProtectionFault` doesn't say read vs write in CX.
- **Test gaps:** no emulator tests for page-fault restart, the `iret` privilege check, syscall EPC+2, an interrupt while
  disabled, user-mode `ctlw`, a fetch crossing a page, `movimm32 $pc`, or flags across a handler. No assembler test touches
  `jumpshort`.

### Language server
- **`eval` can't fold `Name.size/.align/.offset`** (`oak-lsp/src/analysis.rs:372-435`). `B struct{x:u8}` and
  `A struct{a:[B.size u8]}` compile in oakc, but the LSP gives `A` no layout, so completion, hover, field goto and
  type-definition on it all go dead. Make `eval` handle struct properties, or fall back visibly. S-M.
- **Completion falls back to the global list after `.`** (`completion.rs` ~160-175): `X.|`, `S.|` on a scalar static and
  `S.a.|` on a non-struct each return 58-61 unrelated items. Return `[]` when the previous character is `.` and nothing
  matched. S.
- **Nested struct paths** (`Outer.inner.x.offset`) work in oakc but hover and completion handle one or two segments only.
  Reuse `place_struct`'s walk. M.
- **`:` is not a completion trigger character** (`server.rs:45`; triggers are `$ @ .`). S.
- **A missing `core.oak` is silent** (`server.rs:166`): every `usz` looks undefined with no hint. Emit one diagnostic. S.
  `core.oak` itself only gets parse errors (`server.rs:336`). M, low priority.
- **No caching:** `files()` re-reads and re-parses on every request, `core.oak` three times per request, and every
  keystroke re-diagnoses all open documents. Cache the parsed core keyed by its text. S.
- **Hover rough edges:** `ret` hover prints a trailing space; a union field hover returns nothing when the union has no layout
  (`union_property` returns early with `?`, `analysis.rs:574`); hover on an undefined macro returns nothing; hover on `h!` for
  a thin fn shows nothing.
- **Keyword detection** for `loop`, `for`, `break`, `match` in `resolve` doesn't use the parser's `is_stmt_keyword`.
- **Recovery:** an unterminated `A struct { a: u32` loses later declarations such as `S static A`.
- **Verified fine:** UTF-16 positions, CRLF, EOF clamping, emoji before the cursor; no panics on an empty doc, `X.|` at EOF,
  an unterminated string, `{ { {`, `S[|`. `server.rs:handle` is wrapped in `catch_unwind`.

#### Lists that can drift

| List | Where | Should derive from |
|---|---|---|
| `KEYWORDS` | `completion.rs:12` | lexer keywords plus the parser's statement keywords |
| `TYPES` (x3) | oakc, `completion::TYPES`, `docs::type_name` | oakc's `TYPES` |
| storage names `u8/u16/u32/ptr` | `analysis.rs:297,346` | oakc's `name_bits` |
| shorthand names (`mov add sub eq ne lt le load store`) | `docs::builtin` vs oakc `insn` | one shared list; they are not in `INSTRUCTIONS`, so completion never offers them |
| property names (`size align offset`, `bits shift width mask max`) | `property_items`, `docs::*_property` vs oakc ~989-1005 | shared constants |
| register descriptions | `docs::data_desc`, `control_desc` | hard-coded by name |

Mnemonic completion and hover derive from `INSTRUCTIONS`, so new instructions are picked up automatically.

### Tree-sitter and grammar parity
`tree-sitter-oak/src` is byte-identical to a fresh `tree-sitter generate` of `grammar.js`. Precedence, associativity and
operators match the real parser. Differences (the real parser is the source of truth):

| Input | tree-sitter | real parser | Fix |
|---|---|---|---|
| `m asm { [$d0] = 1 }`, `m asm { x = 1 }` | accepted (`grammar.js:233`) | rejected (`parser.rs:804`: assignment starts on `$reg` only) | narrow the grammar to `register`, or extend the parser |
| `y = a +` newline `3` | accepted | "expected an expression, found newline" | fix the comment or the scanner |
| `g(1, 2,)`, `m asm(a, b,) {}` | error (`:146`, `:320`) | accepted (`parser.rs:729,492`) | allow `optional(',')` |
| `d! 1, 2` in a fn body | accepted (`:252`) | rejected | split `macro_call` and `asm_macro_call` |
| `t [1] = 2` in a fn body | ERROR (`token.immediate('[')`, `:331`) | an index | document or ignore |
| `loop = 1`, `x = for`, `match = 1` | ERROR (reserved) | identifiers | keep, note it |
| `é const = 1` | error (ASCII only, `:360`) | accepted (Unicode) | |
| `0XFF`, `0B1` | accepted (`:363-366`) | "invalid digit" (lowercase only, `lexer.rs:332`) | |
| `"\q"` | accepted (`:377`) | error | |
| `&-y` | accepted (`:313`) | error | |

Also: the comment at `parser.rs:1044-1045` says literal fields are "separated by commas or newlines", but both parsers
require commas. Neither parser has label definitions in asm.

Queries: the `@constant` ALL_CAPS rule now comes after the `@variable` fallback and nothing overrides it. Gaps: `_`
(`default_pattern`) has no capture, `break_statement` is captured as a whole node instead of `"break"`, `locals.scm`
doesn't scope `fn` and `block`, and `match` isn't folded. The highlight list for builtin types (`u8 u16 u32`) vs oakc's own
type list should be checked: one report claims `A const u32 = 1` gives "unknown type `u32`"; I could not confirm that, since
`os.oak` compiles with `u32` fields.

Package metadata: `package.json:5` has `"main": "bindings/node"` but no `bindings/` exists; `tree-sitter.json` has no
`folds` or `indents` keys; no README. Corpus gaps (15 tests): trailing-comma args, `else if` chains in asm, `report`,
type tests (`if x: T`), `fn "thin"`, hex/binary/underscore integers, `///` docs, `;` separators, `union(u8)` without a body.

## 3. Hygiene

- **Brittle tests.** `oakc tests::example_file` (`oakc/src/tests.rs:28-33`), `ash-asm lang::tests::example_files`
  (`ash-asm/src/lang/tests.rs:31`), a second `include_str!` of `core.oak` (`oakc/src/tests.rs:421`), and two LSP tests
  (`completion.rs:414-418`, `analysis.rs:1121-1125`) read the live OS sources. `example_file` asserts
  `diagnostics.is_empty()` with no message. Use small inline fixtures or a frozen copy under `oakc/tests/fixtures/`, keep the
  assertions on `_entry` and the `PAGE_TABLE + 7` line, and add one smoke test that the real `os.oak` parses.
- **`just check` fails:** clippy (see the table at the top) and `cargo fmt --check` in `ast.rs:158`, `parser.rs:421`,
  `oakc/src/tests.rs:436/494/515/538`, `ash-emulator/tests/control_flow.rs:41/168`, `oak-lsp/src/analysis.rs:129/699`. Box the
  large `AsmStmt` variant or `#[allow(clippy::large_enum_variant)]` with a comment.
- **`justfile`:** `os-bin` does `mkdir -p target/os` but writes to `os/os.bin`; `just test` needs `cargo-nextest`; I did not
  check whether `just run` needs a program argument.
- **Magic numbers duplicated between emulator and OS:** interrupt numbers 0, 1, 0x08, 0x10 (`ash-emulator/src/lib.rs:47-54`
  vs the `match` arms in `os/os.oak`), CFLAGS bits, and page-table bits (`Top20` vs `MemPageEntry`). Put them in one place
  (e.g. an `INT_*` block in `core.oak`) and add a test that boots the compiled OS.
- **Docs:** there is no README and no Oak language doc. `docs/` has `binary.md` and `calling-convention.md`. One ~100-line
  page covering syntax, interrupt numbers and CFLAGS, the memory map (CODE `0x1000`, DATA `0x2000`, PAGE_DIR `0x3000`,
  KERNEL_STACK `0x5000`) and the mnemonic list would help. M.
- **Workspace:** `chisel`, `byteorder` and `lsp-server` are pinned inline instead of in `[workspace.dependencies]`;
  `chisel = { path = "../chisel" }` appears in three crates. `rand` in `ash-asm` and unused dependencies were not checked.
- **TODO inventory:** only `os/os.oak:183` ("TODO: mark process as exited or something", in a comment). No `todo!()` or
  `unimplemented!()` in code. Note that `if`/`else` in fn bodies is parsed by both parsers but rejected by the compiler
  ("runtime control flow is not supported yet").
- **`oakc/src/lib.rs:1991`:** `msg.push_str(&format!(...))` is a `useless_format`.

## 4. Suggested order

1. Short jumps with labels (item 1), then the compiler could emit short jumps for near targets.
2. The panics and caps (items 2-6, 9, 10) in one pass.
3. `$pc` destination (7), page-crossing fetch (8), odd-aligned instructions (11).
4. `asm_block` recovery, shorthand diagnostics, `Addr ± Int`.
5. LSP: fallback after `.`, `eval` struct properties, `:` trigger, missing-core warning.
6. Tests, fmt, clippy, the debug `println!`, then grammar parity.
7. Docs page and shared constants, once the OS settles.

## Not verified by the reviewers

- The server over stdio (`initialize`, `didChange` ordering, `didClose`), the "in the expansion of" related info, and
  highlights/locals in a real Neovim.
- A triple-nested `for` of 4096 (the run was killed), struct size overflow with huge arrays, a struct nested in a struct in
  an array, and union-in-struct sizing in the LSP.
- Whether the assembler accepts `[reg]` operands in `mov32`/`load32`.
- The real `os.bin` end to end, `just run`, `just os-bin`, unused dependencies, and paging faults run dynamically
  (items 8 and 9 come from reading the code).
