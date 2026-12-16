# Language principles review

Read-only review of `oakc` against four design principles, written by four review agents on 2026-12-16. Nothing here
is fixed yet. Line numbers are `oakc/src/lib.rs` unless noted and drift quickly; re-check before editing. The Oak parser
is `ash-asm/src/lang/parser.rs` (not `chisel`). Effort: **S** small, **M** medium, **L** large.

## The principles (text for the spec)

1. **No frame in `nude`/`thin`.** A `nude` or `thin` fn has no frame: nothing lives on the stack across statements.
   Anything that needs a frame slot (`let`, runtime `for`, params, a result, struct temporaries, struct-returning
   calls, struct-by-value arguments) is an error at the point it is written.
2. **Three phases, visible in the syntax.** Compile-time is marked by `const` (decl, `if`, `for`, `{ }`), `$`
   properties, type tests and `name!` expansion. Link-time is marked only by `@name`. Everything else in a fn body is
   run-time. Values flow compile → link → run, never back, and never by implicit operator promotion. The same text
   gives the same value in every phase.
3. **All basic run-time operations.** Arithmetic (incl. `* / %` and unary `-`), bitwise ops, signed and unsigned
   compares and shifts, indexing, pointer arithmetic, deref, field and bit-field access, and casts work on run-time
   values with correct widths.
4. **Warn on run-time work that could be compile/link-time.** When code is emitted for an expression whose value is
   already known, the compiler warns and names the explicit spelling (`const if`, `const { }`).
5. **Semantics are checked by mutation testing.** Oak/Ash test programs are mutated (operands, widths, operators,
   phase of an expression) and run on the emulator. The results must match the language semantics, so a change that
   breaks a rule fails a test. See P5.

## P1: `nude`/`thin` have no frame

**Status (2026-12-16): G1-G7 fixed.** All frame space now goes through `alloc_frame`, which fails in a nude/thin fn.
The prologue is guarded by `self.plain`. Parameters and results on nude/thin are errors at the declaration, and so is
`_entry fn "thin"`. G8 is allowed, by decision D1. Tests: `nude_and_thin_fns_take_and_return_nothing`,
`nude_and_thin_fns_never_get_a_frame`.

Already rejected: `let` (:2748), runtime `for` (:2852), struct params/results (:750, :2282), `return` in nude
(:2561), `return v` in thin (:2565), calling nude fns or thin fns with a signature (:6258, :6265).

**Root cause of every gap:** the prologue/epilogue is emitted whenever `self.frame > 0` (:842-859) with no check on
`plain`, and three paths raise `self.frame` without checking it.

| # | Gap | Observed | Fix | Effort |
|---|---|---|---|---|
| G1 | Call a struct-returning fn from nude/thin (`Q = mk()`) | silent `subimm32 $sp, 8 … add $sp, 8` | error (:6173-6180) | S |
| G2 | Pass a struct by value, copy or literal (`take(Q)`, `take({:P …})`) | silent frame | error (:6208-6215, :2412-2418) | S |
| G3 | **Miscompile:** early bare `return` in a thin fn with a hidden frame | `ret` skips `add $sp`, returns to garbage | fixed by G1/G2 | S |
| G4 | **Miscompile:** nude fn sets `$sp` in asm and gets a hidden frame | `subimm32 $sp` before the user's `mov $sp`; teardown after `iret` | fixed by G1/G2; guard prologue with `self.plain` | S |
| G5 | Params / return type declarable on nude/thin | `fn(a: u32) "nude"` → "unknown name `a`"; `fn() u32 "thin"` accepted; pinned by `tests.rs:884`, `oak-lsp/src/analysis.rs:1526` | error at the declaration (:740-755) | S |
| G6 | `_entry fn "thin"` | ends in `ret` with no caller | error | S |
| G7 | No single guard | four ad-hoc checks | one `alloc_frame(words, span, what)` that fails when `!plain`; route :2415, 2634, 2795, 2825, 3637, 6177, 6212 through it | M |
| G8 | Expression spills in nude/thin (`G = (G+1) - (H+2)`) | `subimm32 $sp,4; store32 … add $sp,4` (`load_lr` :4160-4190) | see decision D1 | S |

The OS uses only `nude` (`_entry` os/os.oak:93, `trap_handler` os/os.oak:443), and these need plain-fn calls and
scalar expressions. None of G1-G7 breaks it.

## P2: compile / link / run separation

Today the phase is inferred from the expression's position (`is_runtime` :3891, `promotes` :4024, `is_link_block`
:3983), not from its syntax. The spec's claim (§1) that each feature belongs to exactly one phase is false.

**Wrong-result bugs**

| # | Issue | Repro | Observed | Effort |
|---|---|---|---|---|
| B1 | Address `==` folded at compile time | `const if @A + 4 == @B` with B right after A | compile time says 0, run time says 1; `@A < @B` is an error, so `==` and `<` disagree (:2242) | S |
| B2 | Constant pointer cast loses its type | `K const = 0x1000 as ptr u32`; `K + 1` | 0x1001 via const, 0x1004 inline, 0x1001 in `const { }` (:3905) | M |

**Blurred boundaries**

| # | Issue | Effort |
|---|---|---|
| B3 | `IMAGE_END! >> 12` is an error in `const`, silent run-time code in a fn body, one immediate in `const { }` (DN-12). Hits os/os.oak:147, :164 | M |
| B4 | Link values accepted in `let`/assign/args, rejected in indices, `as u8`, `asm { }` operands, plain `@y` static initializers (:994, :1938, :5816). The index error even suggests dropping the `const { }` | S-M |
| B5 | A union literal in a `let` is forced to compile time (:2763); the same literal is run-time when assigned, passed or returned. Contradicts §5.9/§7.8 | S |
| B6 | Bare fn name `h` is an address in `let a = h`, an error in `h + 4` / `const` (:1149) | S |
| B7 | `IMAGE_END!` is a link value as an expression, a run-time load as a statement, and a user `asm IMAGE_END` silently replaces it (:53, :1606, :6237) | S |
| B8 | Diagnostics name the wrong phase: run-time local in `const if`/`asm` → "unknown name"; static in a `const for` bound → "use @name"; "link-time value" kind can't be written in a type test or `const` annotation; spec §4.2 lists addresses as compile-time | S |
| B9 | `const { -1 }` / `const { ~0 }` emit -1; plain `const` gives 4294967295 (:2000) | S |

**Proposed rules** (for spec `#overview`, `#ty-ct`, `#lk-const`, `#lk-promote`)

- R1 Markers: compile-time `const`/`$`/`!`/type tests; link-time only `@`.
- R2 Kinds: one nameable `link` kind covers `addr` and assembler expressions.
- R3 Folding: `link ± int` folds in oakc. Any other operator on `link` only inside `const { }`. Comparisons on
  `link` are never compile-time.
- R4 Flow is downward only. A link value is accepted wherever the assembler can encode it as one immediate or `.word`
  (operand, initializer, RHS, argument, literal field) and rejected where the compiler needs the number (length,
  align, index, pattern, bound, width cut). No implicit link → run promotion of operators.
- R5 Same text, same value (fixes B1, B2, B9).
- R6 A literal's phase depends only on its fields, never on the statement it is in (fixes B5).
- Layout symbols are spelled `@`-names (e.g. `@__image_end`) and reserved (fixes B7).

## P3: run-time operations

Verified by running programs on the emulator. **Works:** `+ - & | ^`, logical shifts, unsigned compares, short-circuit
`&& ||`, assignment and most compound ops, indexing at every width (incl. nested runtime indices), scaled pointer
arithmetic (non-power-of-two sizes too), deref, bit-fields, int/ptr casts, struct copy and by-value, fn pointers.

**Wrong codegen or wrongly accepted**

| # | Bug | Effort |
|---|---|---|
| R-1 | `deref deref` on `ptr ptr u8` loads 32 bits (0xABCD, not 0xCD); pointee stored as a bare name (`pointee_of` :3050) | M |
| R-2 | `let x: u8 = 0x1FF` holds 511; `c: u8 = 250; c += 10` → 260 (`check_let_type` :2647). Sub-word params also unmasked | S |
| R-3 | A `ptr u32` local can be reassigned a `ptr u8` with no error, then reads 32 bits | S |
| R-4 | `W.$len` / `S.$size` as a whole value → "index it first" (`load_value` :3849); `u32.$size` unknown in fn bodies | S |

**Missing or partial**

| Op | Today | Plan | Effort |
|---|---|---|---|
| `x * K` | only power-of-two K; even `a*0` rejected (:4220) | reuse `scale_d0` shift-add (:4106) | S |
| unary `-x` | error (:3761) | emit `0 - x` | S |
| `/=` `%=` | parse error (`ash-asm/src/lang/parser.rs:1114`) | add to `compound_op` | S |
| `x * y`, `x / y`, `x % y` | rejected | emitted helper routines, or ISA `mul32`/`divu32` (emulator edit, on request) | M |
| `ptr - ptr` | power-of-two element sizes only | needs division | M |
| `&place` as an operand, index/field on a call or cast result, `GP.x` through a ptr static | need a `let` | M |
| fn-ptr struct field call `OPS.f(x)` | needs typed `let` | S-M |
| signed types `i8/i16/i32` | none: no signed compare, `sar`, sign extension | compiler-emulated, 1-3 insns each | L |

The ISA has no mul, div, rem, arithmetic shift, signed compare or sign-extending load. Opcode space is free if you
want them in hardware.

## P4: warnings for run-time work that could be compile-time

Warning support exists: `Compiler::warn` (:1033), `--deny-warnings` (`oakc/src/main.rs`), LSP severity mapping
(`oak-lsp/src/convert.rs:159`). One warning exists today (int assigned to a pointer). No names, codes or per-kind
allow/deny.

| Warning | Trigger | Hook |
|---|---|---|
| `const-condition` | runtime `if`/`while` with a constant condition (both arms are still emitted); exempt `while 1` | `jump_unless` :4820 |
| `const-match` | runtime `match` on a constant scrutinee | `fn_match` :4964 |
| `runtime-link-op` | operator on link values outside `const { }` (`IMAGE_END! >> 12`, `const { @B } + 4`) | top of `runtime_binary` :4270 |

- Suppression is writing it explicitly (`const if`, `const { }`, or a `let`); no attribute syntax.
- Attach a `DiagnosticCode` per kind (chisel supports it, the LSP forwards it), and add `--allow/--deny <kind>`.
- Don't warn on `@a < @b` until `const { }` accepts comparisons, since there's no fix to suggest.
- **Hits in os/:** os/os.oak:147 and :164. Both become one `movimm32` with `const { }`.

**Fold in codegen, don't warn** (there is no better spelling): constant index on a pointer (`pte[0]`,
`PORTS[0].timer`; 17 sites in os/os.oak), `p + K` and `p += K` (os/os.oak:334), `(@X as ptr T) + K`. Effort M.

## P5: mutation testing

**Status (2026-12-16): suite built**, `oakc/tests/semantics.rs` (`cargo test -p oakc --test semantics`). About 2.5k
programs over 3 fixed seeds, 0.4 s. It covers the relations below plus the P1 fn kind × statement matrix. Known bugs
are in its `KNOWN` table, each pinned to its id and to the exact wrong outcome: R-1, R-2 (locals and params), B1,
B2, B9/M2, M1, the P3 gaps (run-time `* / %`, `/=` `%=`, unary `-`) and `const { }` comparisons. When a bug is fixed,
its entry fails as stale and must be removed. `OAK_SEED=n OAK_CASES=300` searches wider; 8 such seeds (about 75k
programs) found nothing new. A deliberately injected miscompile (`^` emitted as `or32`) failed 20 cases.

**Today:** `oakc/src/tests.rs` has 222 tests. Most check asm text or error titles; about 67 run on the emulator via
`execute` (:1201). One seeded property test exists, `random_expression_trees_match_a_rust_reference` (:3505), with its
own xorshift `Rng` (:3446) and reference `eval` (:3468). It covers only run-time `+ - & | ^ << >>` on u32, never phase,
width or fn kind. `proptest`/`quickcheck` are not available offline; `rand` is.

**Design**

- New `oakc/tests/semantics.rs`; move `Rng`/`eval` into `oakc/tests/common/mod.rs`.
- One helper compiles, runs, and returns the result word or the error title (no panic). Programs write their result
  through `deref (0x20000 as ptr u32)`.
- Programs come from templates with holes, not AST mutation.
- Oracle: a u32 evaluator following the spec's integer rules (DN-6), plus metamorphic relations.
- Known bugs go in an expected-failure list tagged with review ids (G1, R-2, …): the suite is green now and fails
  when a bug is fixed, so the entry gets removed.
- Fixed seeds in CI; `OAK_SEED` / `OAK_CASES` widen the search locally.

**Mutation operators and relations**

| Operator | Relation checked | Principle |
|---|---|---|
| operator / operand values (edge-biased: 0, 1, 31, 32, 2^31, 2^32-1) | result = reference evaluator | 3 |
| phase: `const`, `const { }`, `let`, static, argument, return | same text, same value in every phase | 2 |
| width u8 / u16 / u32 (local, param, static, element) | store truncates, load zero-extends | 3 |
| pointer element type, index vs `ptr + k` | `p[k]` ≡ `deref (p + k)`, scaled by element size | 2, 3 |
| fn kind nude / thin / plain × statement | frame-needing statements are errors in nude/thin | 1 |
| constant vs run-time operand | constant forms fold or warn, never change the value | 4 |

**Prototype** (scratch only): 62k mutated programs over 6 seeds, about 0.3 s per seed in release. No phase
disagreement. Correct: store truncation, sub-word zero-extension, unsigned compares, scaled pointer arithmetic
(u8/u16/u32 and a 12-byte struct). It reproduced R-2, G1/G2 (both nude and thin) and B2, and hit the missing
run-time `* / %` and unary `-`.

**New problems**

| # | Repro | Observed | Expected | Effort |
|---|---|---|---|---|
| M1 | `c >>= 86`, `c <<= 32` | accepted; amount masked to 5 bits | error, as `c >> 86` already gives | S |
| M2 | `const { ~0x80000000 }` | "value -2147483649 does not fit in 32 bits" | 0x7FFFFFFF, as plain `const` gives (extends B9) | S |
| M3 | `x >> y`, run-time `y` ≥ 32 | uses `y & 31` | spec defines nothing; document it | S |
| M4 | `G.hi += 3` on a union bit-field | rejected | works (principle 3) | S |

Trap, allowed by the spec: for `A static [8 u16]`, `let p = @A; p + 3` adds 3 bytes, while `(@A as ptr u16) + 3`
adds 6. Worth deciding whether `@A` of an array should be `ptr u16` (see D6).

Effort: template suite about 300 lines (S); link-value, pointer-type and warning relations (M); real AST mutation with
shrinking (L).

## Decisions needed

- **D1. Spills in nude/thin. Decided: allowed.** Pushes balanced within one statement (call arguments, expression
  spills) are allowed. "No frame" means nothing lives on the stack across statements. A nude fn must set `$sp` before
  it calls or nests operations; this is documented in spec §7.2.
- **D2. Link-op promotion (B3).** Make it an error (R4), or keep it behind the `runtime-link-op` warning first? The
  warning is the softer step; `--deny-warnings` makes it an error.
- **D3. Bare fn names (B6).** Require `@h` everywhere, or treat bare `h` as `@h`? `@h` fits principle 2.
- **D4. Thin fns with a scalar result in `$d0`.** Allow it as a cheap leaf convention, or keep thin signature-free?
- **D5. Signed integers.** Add `i8/i16/i32` now (L), or defer? Principle 3 asks for them; the OS doesn't need them today.
- **D6. Type of `@A` for an array static.** Untyped address (byte arithmetic) or `ptr T` of the element (scaled)?

## Doc fixes (stale today)

- `oak-spec.html` §8/§9 still list as missing or broken: nested right operands, `null`, `deref (p)`, the all-paths
  return check, the unary-minus message, constant-place reads. All are fixed.
- §1 "each feature belongs to exactly one phase"; §4.2 lists addresses as compile-time; §10 "only addr ± int is folded"
  (false for `==`).
- §7.2 / `docs/calling-convention.md` "Fn kinds": add principle 1. LSP hover `oak-lsp/src/docs.rs:96-102` says a nude
  fn is "emitted exactly as written", which is false under G4.
- `docs/review.md:28` says calling a plain fn is an error; it works now.
- `os/shell.oak` doesn't compile (stale `sys_read`, `SYS_FD`).

## Suggested order

1. ~~P5 template suite~~ Done. Every fix below now flips an entry in its `KNOWN` table.
2. ~~P1 G1-G7: the frame guard.~~ Done.
3. P2 B1, P3 R-1 to R-4, P5 M1/M2/M4: silent wrong values and rejected valid code (S-M).
4. P4 warnings plus kinds and codes (S). Fix os/os.oak:147, :164.
5. P3 cheap ops: `x * K`, unary `-`, `/=` `%=` (S each).
6. P2 rules R1-R6 into the spec, then B2-B9 (S-M each, after D2/D3/D6).
7. Codegen folds for constant indices and pointer offsets (M).
8. Run-time `* / %` helpers, operand-position `&place` (M); signed types (L, after D5).
