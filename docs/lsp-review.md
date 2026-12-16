# oak-lsp review (2026-12-16)

Read-only review by a review agent. Scope: `oak-lsp/src` (7.4k lines). To check claims it ran
`cargo test -p oak-lsp` and `cargo clippy -p oak-lsp --all-targets` into a scratch target dir,
and probes in a scratch copy of the crate that drove `resolve`/`complete`/`oakc::compile`.

Baseline: **85 tests pass**, `cargo fmt --check` is clean, and clippy gives **9 warnings in
oak-lsp** plus 1 in tests.

## Status of earlier review items (docs/review.md "Language server", principles-review.md)

| Item | Status |
|---|---|
| Completion falls back to the global list after `.` | **Fixed** (`X.|` on a scalar and `1.|` both give 0 items) |
| `eval` can't fold `B.$size` in an array length | **Fixed** for one level. Nested paths and member `$len` are still open (C3, C4 below) |
| Nested struct paths `O.i.y.$offset` | **Open**: no value, no hover |
| `:` is not a trigger character (`server.rs:50`) | **Open** |
| A missing `core.oak` gives no warning (`server.rs:171`) | **Open** |
| `core.oak` only gets parse errors (`server.rs:485`) | **Open** |
| No caching; every keystroke re-diagnoses all docs | **Open** (E1-E3) |
| clippy `collapsible_if` in analysis.rs (was :403, now :649-650) | **Open**. The needless clone is fixed |
| `nude` hover says "emitted exactly as written" (`docs.rs:96`, also `analysis.rs:423`) | **Fixed** with the frame guard (both sites; strings not yet shared) |
| G5: the test pins `fn(a: u32, b: ptr u8) u32 "thin"` (`analysis.rs:1526`) | **Fixed**: the test uses a plain fn now. oakc now rejects this form (`oakc/src/lib.rs:745-755`), so the test pins invalid code |
| Brittle tests on live OS sources | Mostly fixed. `tests.rs:653-655` still `include_str!`s os.oak/core.oak/shell.oak, but only for no-panic fuzzing, which is fine. shell.oak is stale |

## Round 1 (2026-12-16)

Done: I1 (`// oak: import <path>` / `// oak: embed <NAME>` header lines, read by the LSP only; the
oakc CLI ignores them), I2, I3 (one string in `docs::{NUDE, THIN, PLAIN_FN}`), I4, I5, I7, I8, I9,
I10, I12 (`registers!` generates `doc()`), I13, I14, I15, I16 (`oakc::compile_lib`; an imported
file is checked through its importer), I17, I18, D3 (`lang::RESERVED`, `lang::binop_prec`,
`oakc::{VALUE_TYPES, STORAGE_TYPES, SECTION_MACROS}`), D4 (`oakc::find_core`), D6, D8, D9 (oak-lsp
is clippy- and fmt-clean), E1, E2, E5. G5 needed no change.

Still open: I6, I11, D1, D2, D5, D7, D10, E3, E4, E6. Also:
- An embed stand-in has size 1 in the LSP (the real size comes from the build).
- An asm parameter is not offered on an empty line inside the asm body (it is once a prefix is
  typed): a binding-visibility quirk in `infer.rs`.
- Finding the importer of a file that has no open importer scans sibling `.oak` files on disk on
  every diagnostics pass (uncached until E3).
- `cargo fmt --check` and `cargo clippy -D warnings` still fail outside oak-lsp (ash-asm, oakc,
  ash-emulator), so `just check` fails on code this round did not touch.

## Round 2 (2026-12-16)

Done: D1 (`oakc::analyze(source, imports) -> Analysis { consts, unions, structs, statics }`, built
from the compiler's own caches; the LSP's copies of the layout, const folding and static placement
code are gone, about 380 lines), I6 (nested `O.i.y.$offset`, member `$len`, completion of both),
I11 (values agree with oakc), E3 + D10 (parses cached per text and imports, disk files per
mtime/length, each import parsed once and shared), E4 (recovery parses token slices: os.oak with
an unclosed fn 2.9 ms → 0.7 ms), E6 (binary search for tokens, a name map for symbols).

Release timings on os.oak with its imports (`cargo test --release -p oak-lsp -- --ignored bench_os
--nocapture`): hover 0.09 ms (was 0.7), didChange + publish 0.8 ms (the oakc compile), a fresh
parse 1.1 ms (it now runs `analyze`).

Still open: D2, D5, D7. Also:
- Declarations found only by recovery (swallowed by an unclosed brace) have no value or layout.
- An address const shows its assembler label (`__image_end`), not `IMAGE_END!`.
- Hovering `y` in `O.i.y` shows `y`'s offset in its own struct; the offset in `O` is on
  `O.i.y.$offset`.
- didChange + publish compiles with oakc, which parses every file again.

## 1. Inaccuracies (verified by probe unless noted)

| # | Item | Where | Problem | Change | Effort |
|---|---|---|---|---|---|
| I1 | **Imports beyond core.oak are unknown** | `server.rs:171-208`, `:452` | Real builds use `--import os/boot.oak` (os.oak), `--import os/user.oak` (gol.oak) and `--embed GOL=…` (justfile). The LSP only imports `core.oak`, so the actual OS sources show false errors: os.oak gives "unknown function `boot`", gol.oak gives 4× "unknown function `sys_*`". | Add a per-file import manifest (an `// oak: import user.oak` header, an `oak.toml`, or `initializationOptions`). Feed it to `compile_with` and to `files()`. Embeds need `NAME static [N u8]` + `NAME_LEN` stubs. | M |
| I2 | Completion doc for struct fields shows the offset as the type name | `completion.rs:203-210` | `format!("`{0}.{field}.$offset`", m.offset, …)` puts the *offset* in `{0}`, then `replacen("`0.", …)` patches only offset 0. A field at offset 4 shows `` `4.b.$offset` ``. | Format with `s.name` directly and drop the `replacen`. | S |
| I3 | **Fixed.** `nude` hover is false | `docs.rs:96-99`, `analysis.rs:423` | It says "emitted exactly as written, without any compiler-added code". The compiler forbids params, return types, `let`, `return` and runtime `for`, and a nude fn "cannot be called" (`lib.rs:4770`). The frame guard (principle 1) will add checks too. | Rewrite: no frame or calling convention; an entry point or handler; not callable; no params, result, `let` or `return`; pushes must balance (once the guard lands). Generate one string used by both sites. | S |
| I4 | Section-macro hover is wrong | `docs.rs:147` | It says "cannot be used for … a `const` value", but `K const = IMAGE_END!` compiles (it is a link-time `Addr`). | Say: link-time address. Usable in `const`, `const { }` and statics, but not where a compile-time int is required (array length, `align`). | S |
| I5 | `const if` and `const for` hover as their runtime forms | `analysis.rs:886-900`, `docs.rs:40` | Hovering `if` in `const if` shows the runtime `if` doc. The `"const if"` entry in docs.rs is never looked up (dead). `const` in `const for` shows the declaration doc. | When the previous token is `Const`, look up `"const if"` or `"const for"`. | S |
| I6 | Nested member paths and member `$len` don't fold | `analysis.rs:744-785` (`prop_value`), `infer.rs:644` (`field` on `Ty::Member`), `docs.rs` `struct_property` | `O.i.y.$offset` and `O.a.$len` compile in oakc (probe C5/C6) but get no value or hover in the LSP. Completion after `O.a.$` offers only `$offset`, `$size` (no `$len`). | Walk the member path the way oakc does (`lib.rs:1820-1850`). Better: take the values from oakc (D1). | S-M |
| I7 | Expression typer ignores precedence | `infer.rs:874-890`, `:695` | Binary operators fold flat, left to right. `let p = b + i * 2` (b: `ptr C`) infers `u32` and should be `ptr C`. | Use the parser's precedence table (export it), or type the AST (D2). | S |
| I8 | `as` is treated as postfix | `infer.rs:1109` | The parser makes `as` looser than prefix operators (`parser.rs:1131`). The LSP reads `deref b as u8` as `deref (b as u8)` and gives `u32` instead of `u8`. Same for `-x as u8`. | Apply `as` after `unary()`, not inside `postfix`. | S |
| I9 | Type completion ignores position | `completion.rs:27`, `:477` | `S static |` offers `int str reg ctl mem addr any`, which oakc rejects ("not a storage type"). `K const |` offers `u8`…, and oakc rejects `K const u8` (probe C15). | Use two lists: value types (const, asm params) and storage types (static, field, `let`, `ptr`, `as`). Take both from oakc. | S |
| I10 | Keywords inside `asm {}` | `completion.rs:579-580` | Offers `fn let loop while return…`, which are invalid in an asm block (oakc: "`loop` is a keyword and cannot be used as a name"). | Inside asm, offer only `const`, `report`, mnemonics, macros and registers. | S |
| I11 | Const values that oakc rejects | `analysis.rs:683-742` | `0x1_0000_0000` shows the value 4294967296 (oakc: "does not fit in 32 bits"). A union without its `_` filler shows a layout (oakc errors). `null`, `"abc".$len` and `1<<32` give no value or a different result. | These go away with D1. Otherwise add the u32 literal check and the union-coverage check. | S |
| I12 | Register hovers | `docs.rs:205-228` | `$cflags` has an empty description. `$flags` says "general purpose" but it holds status flags. `$s` is also listed as general purpose. These strings copy the enum doc comments by hand. | Have `registers!` emit the doc strings (`DataRegister::DOCS`) and use them. | S |
| I13 | Keyword docs are stale or narrow | `docs.rs:12` (fn), `:28` (struct), `:60` (let) | fn: "call it as a statement" and "body is asm blocks, if/else, loops…", but calls work as `let` and argument values and bodies have `let`/`match`/`return`. struct: fields can't be `ptr T`/fn pointers, and "`NAME[i].field = value` stores" (reads work too). let: initializer "an int, a register, a static's word or a local", but it can be any runtime expression or call. | Revise against `docs/oak-spec.html`. Ideally generate the hover text from the spec, or check it with a doc test. | S |
| I14 | `//` comments shown as docs | `analysis.rs:664` | `doc_above` takes `//` and `///`. The spec (§lexical, DN-21) says `///` is the documentation convention, so commented-out code above a decl shows in hovers. | Only `///`. Or have the lexer keep doc trivia (D5). | S |
| I15 | Rename is unsafe | `server.rs:363-372`, `analysis.rs:1375-1398` | (a) The validity check uses `completion::KEYWORDS`/`TYPES`, which include `report`/`null` (legal names) but don't come from the parser's `RESERVED` (not exported). (b) No collision check, so a rename can capture an existing name. (c) Renaming a `core.oak` symbol only edits the current file and core.oak, not other open files that use it. | Export `lang::RESERVED` and use it. Refuse a rename that collides. Search all open docs for core symbols. | M |
| I16 | `core.oak` diagnostics | `server.rs:485` | Only parse errors show while editing core.oak. Its semantic errors appear pinned at line 0 of *other* files instead. | Add `oakc::compile_lib` (no `_entry` requirement) and use it for core. | M |
| I17 | Missing core and `:` trigger | `server.rs:171`, `:50` | Still open from the earlier review. | One diagnostic when core is missing. Add `":"` to the triggers. | S |
| I18 | Publish has no version | `server.rs:151` | `version: None`, so the client can apply stale diagnostics to newer text. | Store the version with the text and send it back. | S |

## 2. Code smells

| # | Item | Where | Problem | Change | Effort |
|---|---|---|---|---|---|
| D1 | **Compiler logic copied into the LSP** | `analysis.rs:514-785` (`type_size`, `union_layout`, `size_align`, `struct_layout_of`, `eval`, `prop_value`), `analysis.rs:243-275` (static section and 4096-alignment rule), `infer.rs:265-315` (a *second* `size_align` and `eval_len`, plus `parse_int`, which copies the lexer) | About 400 lines mirror `oakc` `layout_union/layout_struct/eval/size_value/statics` (`lib.rs:903-1033`, `1268-1560`, `1567-1950`) and have already drifted (I6, I11). `Env::eval_len` folds only an int literal or a const name, so `[N*2 E]` gets no size there while `analysis::eval` handles it. | Expose an `oakc::analyze(src, imports) -> Analysis { diagnostics, consts: name→Value, unions, structs, statics: name→{section, align, size, len} }` built from the compiler's existing caches. The LSP then reads layouts and values instead of computing them. Keep a fallback for files that don't parse. | M-L |
| D2 | **A second expression parser** | `infer.rs` (1.9k lines: `Cur`, `collect_bindings`, `chain_start`, `brace_kind`, `literal_at`) | A token-based re-parse of statements and expressions. It exists because a fn body that fails to parse becomes a placeholder. It already disagrees with the parser (I7, I8, `for` headers re-sliced as text at `infer.rs:1440-1455`). | Long term: statement-level recovery in `parser.rs`, so bodies survive errors and the LSP can type the AST with the compiler's `place_ty`/`agg_ty`. Short term: share the precedence table and the `as` rule. | L |
| D3 | Lists copied by hand | `completion.rs:23-40` (KEYWORDS/TYPES/STATEMENT/EXPR/DECL), `infer.rs:839` (NOT_CALLEES), `analysis.rs:946-1000` (inline keyword lists), `infer.rs:333` and `docs.rs:110` (SECTION_MACROS twice), plus `oakc section_label` and `ash_asm::assembler::LAYOUT_SYMBOLS`. Type names appear in `infer.rs:110`, `:518` and `completion.rs:27`, while oakc's `TYPES` is private. | Six lists that drift independently. | Export `lang::RESERVED`, `oakc::{VALUE_TYPES, STORAGE_TYPES, SECTION_MACROS}` and build everything from them. | S |
| D4 | core.oak discovery copied | `server.rs:171-186` vs `oakc/src/main.rs:90-99` | The LSP compares paths and oakc canonicalizes them, so a symlink gives different results. | `oakc::find_core(path) -> Option<PathBuf>`. Use the same function for the import manifest (I1). | S |
| D5 | Comment scanning copied from the lexer | `completion.rs:50-115` (`in_comment_or_string`), `analysis.rs:664` (`doc_above`) | Re-implements comment and string lexing on chars. | Have `lang::lex` optionally return comment trivia spans. | S-M |
| D6 | Dead and vestigial code | `analysis.rs:87,92,184` (`#[allow(dead_code)]` `id`, `parse_ok`, `symbol()` used only in tests); `analysis.rs:236` (`#[allow(unreachable_patterns)]`); `infer.rs:646` (`let _ = prop;`); `infer.rs:656-659` (a one-arm `match` with a stale comment); `infer.rs:1425-1429` (`let _ = c;`: the comment says "skip the whole block" but nothing is skipped); `completion.rs:197` (`let _ = env;`); `completion.rs:313` (if/else with identical arms); `analysis.rs:1405` (`f.uri.as_str().len() > 0`, always true); `docs.rs:40` (`"const if"` never used); `infer.rs:923` (a `deref` local check, but `deref` is reserved) | Noise. Two of these mislead readers. | Delete them, or `#[cfg(test)]` `symbol()`. Fix the `for`-header skip or the comment. | S |
| D7 | Long functions | `collect_symbols` `analysis.rs:205-490` (~285 lines, one arm per decl kind), `collect_bindings` `infer.rs:1249-1488` (~240), `resolve_ident` `analysis.rs:910-1025`, `complete` `completion.rs:339-510` | Hard to change and to test one piece. | Split by decl kind and binding kind. Hover `facts` strings belong in `docs.rs`. | M |
| D8 | Server error handling | `server.rs:106-126` (`serde_json::from_value(n.params)?` in notifications), `:280` (unknown method → `InvalidParams`), `:512` (`erased::ToJson`) | A malformed notification ends `main_loop` and the server exits. Unknown methods should return `MethodNotFound`, and an invalid rename should return `RequestFailed`. The `erased` trait-object module is indirection that does nothing. | Log and skip bad notifications. Use the right error codes. Call `serde_json::to_value` in each arm. | S |
| D9 | Clippy | `analysis.rs:649-650` (collapsible_if ×2), `:1405` (len_zero), `completion.rs:313`, `:428` (identical blocks), `infer.rs:656` (match→let), `:876`, `:1071` (while let), `:1463` (redundant closure), `tests.rs:531` (replace with itself) | `just check` uses `-D warnings`, so it fails. | `cargo clippy --fix` plus the manual ones. | S |
| D10 | Ownership of parsed data | `server.rs:195-208` | `files()` parses core twice per request: as import text inside `parse_with` (`analysis.rs:117`), then again as `FileData::parse`. Core symbols are computed without the main file, and main's with core, so there are two sources of truth. | Parse core once into a cached `FileData` + `lang::File` and pass `&lang::File` imports. | S |

## 3. Efficiency

Measured in release on os.oak (11.6k chars): oakc compile ≈ 0.95 ms, `FileData::parse_with` ≈ 0.55 ms,
`Infer::new` ≈ 0.1 ms, and parse of a broken file ≈ 3.5 ms. Debug builds are ~10× slower. Nothing is
slow at today's file sizes. The items below are about scaling and wasted work.

| # | Item | Where | Problem | Change | Effort |
|---|---|---|---|---|---|
| E1 | All open docs recompiled on every keystroke | `server.rs:104-135` (`publish_all` on open/change/save/close) | Editing `a.oak` recompiles every open doc, although only a `core.oak` edit affects the others. `didSave` recompiles even though full sync already has the text. | Recompile only the changed doc, or all docs if it is core (or an import, with I1). Skip `didSave` when the text is unchanged. | S |
| E2 | No debounce or coalescing; diagnostics block requests | `server.rs:89-101` | Single-threaded loop: a burst of `didChange` events is compiled one by one, and a completion request queued behind them waits. | Drain the channel (`try_recv`) before compiling and keep only the last text per URI. Answer pending requests first, then publish. | S |
| E3 | No cache of parsed files | `server.rs:162-208` | Each request re-reads core from disk if it isn't open, clones the doc text, re-lexes and re-parses the file and core (core twice, D10), and rebuilds `LineIndex` (a `Vec<char>`, 4 B/char). | Cache `FileData` per (uri, version) and core per text hash. Invalidate on change. | M |
| E4 | Quadratic recovery on broken files | `analysis.rs:131-172` | For each top-level decl lost to an unclosed brace, it builds a *full-file* masked copy and re-parses it: O(decls × file). os.oak: 3.5 ms vs 0.55 ms. | Parse only the slice `from..to` (a `Source` with an offset), or recover in the parser (D2). | S-M |
| E5 | `Infer::new` rebuilt per lookup | `analysis.rs:924` (`resolve_ident`), `:870`, `:1349`, `:1377`, `references` Field arm `:1406-1420` | `references` on a field calls `resolve()` for every same-named token after a dot, and each call rebuilds `Infer` (pairs, asm map, all bindings): O(hits × file). `Infer::visible(i)` allocates a Vec per token in the Local/Symbol arms. | Build `Infer` once per file per request and pass it down. Add a `visible_has(name, decl_tok, i)` that doesn't allocate. | S |
| E6 | Linear scans | `token_at` `analysis.rs:813`, `token_from` `completion.rs:332`, `Env::lookup` `infer.rs:244` (per name per file), `in_comment_or_string` from the start of the file | Fine at this size. | Binary search on token starts. A `HashMap<name, SymId>` in `FileData`. | S |

## Suggested order

1. **Quick fixes for wrong output** (S each): I2 (offset doc bug), I3/I4/I5/I12/I13 (hover text; put the
   nude/thin wording in one place matching principle 1), I9/I10 (completion lists), D9 clippy, D6 dead code, D8 error
   handling, I17 (`:` trigger, missing-core warning), and G5 (fix the `analysis.rs:1526` test).
2. **I1 import manifest** + D4 `find_core`: removes the false errors on os.oak and gol.oak, today's most visible problem.
3. **E1/E2/I18**: recompile only what changed, coalesce changes, send versions. Then E3/D10 caching.
4. **D1 `oakc::analyze`**: one source of truth for layouts, const values and static placement. Fixes I6/I11 and deletes
   ~400 lines. Export D3's lists at the same time.
5. **I7/I8**: precedence and `as` in `infer.rs`, as a stopgap.
6. **D2 + E4**: parser statement-level recovery, then type the AST and retire most of `infer.rs`. Also the mutation-test
   principle: run `resolve`/`complete` over mutated fixtures and compare inferred types against `oakc` on the inputs that
   compile.
