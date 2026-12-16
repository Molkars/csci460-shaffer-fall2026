//! Hover documentation for everything that is not a user symbol: keywords,
//! builtin types, builtin functions, registers and union properties.

use ash_asm::{ControlRegister, DataRegister};

pub fn block(sig: &str, body: &str) -> String {
    format!("```oak\n{sig}\n```\n\n{body}")
}

/// What a `"nude"` fn is; shared by the keyword hover and a nude fn's hover.
pub const NUDE: &str = "A `nude` fn has no frame and no calling convention: no prologue, epilogue or `ret` is added around the body. It takes no parameters, returns nothing and cannot hold `let`, `return`, a runtime `for` or a struct temporary; only pushes balanced within one statement (call arguments, operation spills) touch the stack, so set `$sp` in `asm` before calling or nesting operations. It cannot be called: it is an entry point or a trap handler.";

/// What a `"thin"` fn is; shared by the keyword hover and a thin fn's hover.
pub const THIN: &str = "A `thin` fn is a real function, emitted once and ended with `ret`. Call it as `name()` or `name!`, which emits `call name`. It has no frame: it takes no parameters, returns nothing and cannot hold `let`, a runtime `for` or a struct temporary (pushes balanced within one statement are fine); a bare `return` leaves it. It may clobber every register except `$sp`.";

/// What a plain fn is, for a plain fn's hover.
pub const PLAIN_FN: &str =
    "A plain fn: it has a stack frame (`let` locals, runtime `for`) and returns with `ret`.";

pub fn keyword(name: &str) -> Option<String> {
    let (sig, body) = match name {
        "fn" => (
            "name fn [(param: Type, ...)] [ReturnType] [\"nude\"|\"thin\"] { ... }",
            "declares a function. A plain fn gets a stack frame (so it can use `let` locals and runtime `for i : a < b` loops) and returns with `ret`. Call it as `name(args)`: as a statement, or as a value anywhere a runtime expression goes (`let x = f(a)`, `g(f(1), 2)`, `if f(x) == 0`); the result comes back in `$d0`. `\"nude\"` and `\"thin\"` fns have no frame, see their docs.\n\nThe body is a list of statements: `let`, assignments, `if`/`else`, `const if`, `loop`/`while`/`for`/`const for`, `match`, `return`, `break`/`continue`, calls, macro calls and `asm { ... }` blocks.",
        ),
        "const" => (
            "name const [type] = value\nconst { expr }",
            "declares a compile-time constant. The value is evaluated by the compiler and never occupies memory.\n\n`const { expr }` is an expression block, evaluated without running any code: its operands are ints, consts, `Type.$size` and friends, `@name` and section macros such as `IMAGE_END!`, combined with `+ - * / % << >> & | ^ ~`. If everything folds it is a plain compile-time int (an array length, an `align`); if it involves an address it is a link-time value that the assembler computes, e.g. `let frame = const { @PAGE_TABLE >> 12 }` or `.base = const { @PAGE_TABLE >> 12 }` in a union literal. Locals, calls and a static's value are errors inside it.",
        ),
        "static" => (
            "name static [align(n)] type [= value]",
            "declares a static variable. `@name` is its address. `align(n)` raises its alignment to `n` bytes, a power of two up to 4096 (a const such as `align(PAGE_SIZE)` works); page-sized arrays such as page tables are already page aligned.",
        ),
        "union" => (
            "Name union(u32) { field: bits, rest: _ }",
            "declares a bit-field layout over `u8`, `u16`, `u32` or another union. Fields are placed from the most significant bit down, separated by newlines or commas; `_` takes the remaining bits.\n\nUse `Name.field.$shift`, `.$width`, `.$mask`, `.$max` and `Name.$size`, `Name.$bits` in constants. Compile-time properties start with `$`, so a field can be called `size` or `max`.",
        ),
        "struct" => (
            "Name struct { field: Type, ... }",
            "declares a memory layout. Fields are placed in order, each at a multiple of its own size (alignment), and the struct is padded to its largest alignment. A field can be `u8`, `u16`, `u32`, a `ptr T`, a fn pointer `fn(A) R`, a union, another struct or an array `[n T]`.\n\nUse `Name.$size`, `Name.$align`, `Name.field.$offset` and `Name.field.$size` in constants (compile-time properties start with `$`, so a field can be called `size` or `len`). A static can have a struct type (or be an array of them): `NAME.field` and `NAME[i].field` read a field and `NAME[i].field = value` stores one. A `ptr` to a struct reaches its fields the same way, `p.field`.",
        ),
        "asm" => (
            "name asm(params) { ... }   |   asm { ... }",
            "declares a compile-time assembly macro (called as `name!(args)`), or, inside a function, starts a block of raw instructions. As `asm { ... }` in a `match (...)` it is a value: whatever the block leaves in `$d0` (not checked by the compiler).",
        ),
        "if" => (
            "if cond { ... } else { ... }",
            "runtime conditional in a `fn`: the condition (a local, static, data register or constant) is tested when the program runs, and the block runs if it is not zero. A comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`) branches directly on the compare. All comparisons are unsigned: there is no signed integer type, so `0 - 1 > 0`. In an asm block use `const if`.",
        ),
        "const if" => (
            "const if cond { ... } else { ... }",
            "compile-time conditional: the condition is evaluated by the compiler (`v: Type` tests an argument's type) and only the taken branch is emitted. Works in `fn` and `asm` bodies.",
        ),
        "const for" => (
            "const for i < N { ... }\nconst for i : a < b { ... }",
            "compile-time loop: the body is unrolled once per value of `i`, from `a` (or 0) up to `b` (`<`) or through it (`<=`). Both bounds must be compile-time ints. Inside the body `i` is a compile-time int, usable as an array index, a macro argument or in a `const if`. Works in any fn body, `nude` and `thin` included, but not inside an `asm` block. `continue` jumps to the end of the current copy of the body.",
        ),
        "else" => (
            "else { ... }   |   else if cond { ... }",
            "the branch of an `if` taken when its condition is false. `else if` chains to any depth (also with `const if`); conditions are tested in order and the first true one runs, later ones are never evaluated.",
        ),
        "loop" => (
            "loop { ... }",
            "repeats the body forever: a label at the top and a `jump` back to it. Leave it with `break`.",
        ),
        "while" => (
            "while cond { ... }",
            "repeats the body while `cond` holds. The condition is tested before every pass (same forms as `if`: a runtime comparison, or any value, nonzero is true). `break` leaves the loop, `continue` jumps back to the test.",
        ),
        "for" => (
            "for i < N { ... }\nfor i : a < b { ... }\nconst for i < N { ... }",
            "`for i : a < b` (or `<=`) is a runtime counting loop, `for (i = a; i < b; i++)`: `i` is a new local (a stack slot, like `let`, only in a plain `fn`) set to `a` once; before each pass `i < b` is tested (unsigned, `b` re-evaluated every time, any runtime expression), after each pass `i` goes up by 1. `break` leaves it, and the body may assign `i`. `for i < N` is `for i : 0 < N`.\n\n`const for i < N` (or `const for i : a < b`) unrolls the body at compile time, once per value: both bounds must be compile-time ints. Inside the body `i` is the compile-time int, usable as an array index or a macro argument.",
        ),
        "let" => (
            "let name = value\nlet name: Type = value",
            "declares a local: a new 4-byte stack slot in the fn's frame, set to `value`, any runtime expression: an int, a register, a static, a local, arithmetic, a `deref`, a cast or a call (`let x = f(a) + 1`). Only allowed in a plain `fn`, not a `nude` or `thin` one. The name lasts to the end of its block and may shadow an earlier one. Assign with `name = v` or `name += v`.\n\nThe type is inferred from the initializer (a pointer, a union word, a struct copy, a call's result) or fixed with an annotation: `let p: ptr [4 E] = ...`. A struct local owns a copy of its words; `&name` is a pointer into it.",
        ),
        "null" => (
            "null",
            "the zero pointer: a compile-time 0 of type `ptr opaque` that can be assigned to and compared with any pointer (`P = null`, `if P == null`). A declaration or local named `null` shadows it.",
        ),
        "_" => (
            "_",
            "in a union, `name: _` takes the bits the other fields leave; as a `match` arm, `_ =>` runs for every other value and must come last.",
        ),
        "deref" => (
            "deref ptr   |   deref ptr = value",
            "reads the word a pointer points to, or stores to it when it is the target of an assignment. `deref` is a reserved prefix operator: the operand is a `ptr T` static or local, a parenthesized expression (`deref (p as ptr u32)`) or another `deref`; `deref a.b` dereferences `a.b` and `deref p + 1` is `(deref p) + 1`. `*p` is not valid.",
        ),
        "as" => (
            "expr as ptr T   |   expr as u8 | u16 | u32",
            "converts a word without running code: an int to a pointer (`(x << 12) as ptr MemPageEntry`), a pointer to an int, or one pointer type to another. `as u8` and `as u16` cut a run-time value to that width. The result keeps its new type, so `let t = x as ptr T` then `t[i]`, `t.field`, `deref t` and `t + 1` work. It binds tighter than any binary operator: `a << 12 as ptr T` is `a << (12 as ptr T)`.",
        ),
        "break" => (
            "break",
            "leaves the innermost `loop`, `while` or runtime `for`, jumping past its end. Skips a `for`'s increment.",
        ),
        "continue" => (
            "continue",
            "starts the next pass of the innermost loop: back to the top of a `loop`, to the test of a `while`, to the increment and bound test of a runtime `for`. In a `const for` it jumps to the end of that unrolled copy of the body. An error outside a loop.",
        ),
        "return" => (
            "return [value]",
            "leaves the fn. In a plain `fn` with a return type the value is evaluated into `$d0` (the return register) and control jumps to the fn's epilogue, which tears down the frame and `ret`s. A fn without a return type takes no value, and a `thin` fn uses a bare `return`. Not allowed in a `nude` fn.",
        ),
        "match" => (
            "match value {\n  0 => handler()\n  1..4 => other()\n  _ => { ... }\n}",
            "runs the first arm whose pattern matches the scrutinee. The scrutinee is any expression, or an `asm { ... }` block (`match (asm { ... }) { ... }`), whose value is whatever the block leaves in `$d0` when it ends, which the compiler cannot verify. The patterns are compile-time ints (literals or consts), each value at most once, or ranges `a..b` (half-open) and `a..=b`. An arm is a single statement (`name()`, `name!`) or a `{ block }`, one per line. The `_ =>` arm is required and must be last. All comparisons run before any arm, so `$d0` is intact until an arm starts; arms may clobber anything. `break` inside an arm leaves the enclosing `loop`.",
        ),
        "nude" => ("name fn \"nude\" { ... }", NUDE),
        "thin" => ("name fn \"thin\" { ... }", THIN),
        _ => return None,
    };
    Some(block(sig, body))
}

/// what a section-boundary macro (one of [`oakc::SECTION_MACROS`]) stands for
pub fn section_macro_meaning(name: &str) -> Option<String> {
    if !oakc::SECTION_MACROS.contains(&name) {
        return None;
    }
    if name == "IMAGE_END" {
        return Some("the address just past the whole image, rounded up to a page boundary".into());
    }
    let (sec, edge) = name.split_once('_')?;
    let sec = sec.to_ascii_lowercase();
    Some(if edge == "START" {
        let what = match sec.as_str() {
            "text" => " (the code)",
            "data" => " (initialised statics)",
            "bss" => " (zero-initialised statics)",
            _ => "",
        };
        format!("the address where the `.{sec}` section{what} starts")
    } else {
        format!("the address just past the end of the `.{sec}` section")
    })
}

/// hover text for `TEXT_START!` and friends
pub fn section_macro(name: &str) -> Option<String> {
    let body = section_macro_meaning(name)?;
    Some(block(
        &format!("{name}!"),
        &format!(
            "builtin macro: {body}. It is a link-time address that the assembler fills in after laying out the sections. It works in code and asm blocks (`mov $d0, {name}!`), in a `const` (`K const = {name}!`), inside `const {{ }}` (`const {{ {name}! >> 12 }}`, also as a static's value: `S static u32 = const {{ {name}! }}`), and in a fn body it can be computed at runtime (`{name}! - TEXT_START!`, comparisons). It is not a compile-time int, so it cannot be an array length or an `align(...)`."
        ),
    ))
}

pub fn type_name(name: &str) -> Option<String> {
    let body = match name {
        "int" => "a compile-time integer.",
        "str" => "a compile-time string; `s.$len` is its length in bytes.",
        "reg" => "a data register such as `$d0`.",
        "ctl" => "a control register such as `$cdir`.",
        "mem" => "a memory operand, `[$reg]`.",
        "addr" => "an address: the address of a static (`@name`) or a label.",
        "any" => "accepts any kind of value.",
        "u8" => "unsigned 8-bit storage type.",
        "u16" => "unsigned 16-bit storage type.",
        "u32" => "unsigned 32-bit storage type, the word size.",
        "ptr" => {
            "`ptr T` is a 32-bit address of a `T`, which can be `opaque` when the layout is unknown, a storage type, a union, a struct or another pointer."
        }
        "opaque" => {
            "the pointee of a pointer to data with no known layout, `ptr opaque`. It has no size, so it only exists behind a `ptr`."
        }
        _ => return None,
    };
    Some(block(name, &format!("builtin type: {body}")))
}

pub fn builtin(name: &str) -> Option<String> {
    Some(match name {
        "report" => block(
            "report [value ...] \"message\"",
            "builtin statement inside `asm` blocks. When the compiler reaches it, it stops with a compile error and never returns. The last argument is the message; any earlier arguments are values shown as a note on the error.\n\n```oak\nreport v \"unexpected value\"\n```",
        ),
        "mov" => block(
            "mov dst, src",
            "shorthand for `mov32` when `src` is a register, or `movimm32` when it is an int or address.",
        ),
        "add" => block(
            "add dst, src",
            "shorthand for `addimm6` when `src` is an int from 0 to 63, `addimm32` for any other int or an address, or `add32` when it is a register.",
        ),
        "sub" => block(
            "sub dst, src",
            "shorthand for `subimm6` when `src` is an int from 0 to 63, `subimm32` for any other int or an address, or `sub32` when it is a register.",
        ),
        "eq" | "ne" | "lt" | "le" => block(
            &format!("{name} ra, src"),
            &format!(
                "shorthand for `{name}32` when `src` is a register, or `{name}imm32` when it is an int or address. Sets the condition flag, which `cjump` tests."
            ),
        ),
        "load" => block("load dst, src", "shorthand for `load32`."),
        "store" => block("store dst, src", "shorthand for `store32`."),
        _ => return None,
    })
}

/// A register's doc comment from `ash_asm` as markdown: the one-space indent
/// of each `///` line is dropped and `[Self::CR]` links become `` `$cr` ``.
fn register_doc(doc: &str) -> String {
    let mut out = doc
        .lines()
        .map(|l| l.strip_prefix(' ').unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");
    while let Some(i) = out.find("[Self::") {
        let Some(len) = out[i..].find(']') else { break };
        let reg = out[i + 7..i + len].to_ascii_lowercase();
        out.replace_range(i..=i + len, &format!("`${reg}`"));
    }
    out.trim().to_string()
}

/// hover for the register `$name` (without the `$`)
pub fn register(name: &str) -> String {
    let upper = name.to_ascii_uppercase();
    let lower = name.to_ascii_lowercase();
    let found = DataRegister::from_name(&upper)
        .map(|r| ("data", r.name(), r.value(), r.doc()))
        .or_else(|| {
            ControlRegister::from_name(&upper).map(|r| ("control", r.name(), r.value(), r.doc()))
        });
    if let Some((kind, n, v, doc)) = found {
        return block(
            &format!("${lower}"),
            &format!("{kind} register `{n}` (number {v}): {}", register_doc(doc)),
        );
    }
    if name.is_empty() {
        return block("$", "bare register");
    }
    block(&format!("${name}"), "unknown register")
}

/// How a union is laid out, as oakc computes it.
pub type UnionLayout = oakc::UnionInfo;

/// hover for `Union.<prop>` or `Union.field[.<prop>]`
pub fn union_property(union: &str, l: &UnionLayout, path: &[String]) -> Option<String> {
    match path {
        [p] if p == "$size" => Some(block(
            &format!("{union}.$size = {}", l.bits / 8),
            "size of the union in bytes",
        )),
        [p] if p == "$bits" => Some(block(
            &format!("{union}.$bits = {}", l.bits),
            "size of the union in bits",
        )),
        [f] => {
            let f = l.fields.iter().find(|x| &x.name == f)?;
            let max = (1u64 << f.width) - 1;
            Some(block(
                &format!(
                    "{union}.{} ({} bit{})",
                    f.name,
                    f.width,
                    if f.width == 1 { "" } else { "s" }
                ),
                &format!(
                    "field of `{union}`: shift {}, width {}, mask `{:#x}`, max `{max:#x}`.\n\nProperties: `$shift`, `$width`, `$mask`, `$max`.",
                    f.shift,
                    f.width,
                    max << f.shift
                ),
            ))
        }
        [f, p] => {
            let f = l.fields.iter().find(|x| &x.name == f)?;
            let max = (1u64 << f.width) - 1;
            let (v, what) = match p.as_str() {
                "$shift" => (
                    f.shift as u64,
                    "distance of the field's lowest bit from bit 0",
                ),
                "$width" => (f.width as u64, "number of bits in the field"),
                "$max" => (max, "largest value that fits in the field"),
                "$mask" => (max << f.shift, "bit mask of the field, in place"),
                _ => return None,
            };
            Some(block(
                &format!("{union}.{}.{p} = {v} ({v:#x})", f.name),
                what,
            ))
        }
        _ => None,
    }
}

/// How a struct field is laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberLayout {
    pub name: String,
    pub offset: u32,
    /// bytes, all of an array if it is one
    pub size: u32,
    /// bytes
    pub align: u32,
    /// the type as written, `u32` or `[4 u8]`
    pub ty: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    pub size: u32,
    pub align: u32,
    pub fields: Vec<MemberLayout>,
}

/// hover for a struct field: its size, offset and alignment in bits
pub fn field_hover(name: &str, f: &MemberLayout) -> String {
    let (size, off, align) = (f.size * 8, f.offset * 8, f.align * 8);
    block(
        &format!("{name}.{}: {}", f.name, f.ty),
        &format!(
            "size: {size} bits, offset: {off} bits (byte {}), align: {align} bits",
            f.offset
        ),
    )
}

/// hover for `Struct.<prop>` or `Struct.field[.<prop>]`
pub fn struct_property(name: &str, l: &StructLayout, path: &[String]) -> Option<String> {
    match path {
        [p] if p == "$size" => Some(block(
            &format!("{name}.$size = {}", l.size),
            "size of the struct in bytes, including padding",
        )),
        [p] if p == "$align" => Some(block(
            &format!("{name}.$align = {}", l.align),
            "alignment of the struct in bytes",
        )),
        [f] => Some(field_hover(name, l.fields.iter().find(|x| &x.name == f)?)),
        _ => None,
    }
}

/// hover for `Struct.a.b.<prop>`: a property of a (nested) struct field
pub fn member_property(m: &oakc::Member, prop: &str) -> Option<String> {
    let (v, what) = match prop {
        "$offset" => (
            m.offset,
            "distance of the field from the start of the struct, in bytes",
        ),
        "$size" => (m.size, "size of the field in bytes"),
        "$len" => (m.len?, "number of elements of the array field"),
        _ => return None,
    };
    Some(block(&format!("{}.{prop} = {v} ({v:#x})", m.path), what))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{FileData, hover_markdown, resolve};
    use lsp_types::Url;

    fn hover(src: &str, needle: &str, nth: usize, off: usize) -> String {
        let f = FileData::parse(&Url::parse("file:///tmp/docs-tests/a.oak").unwrap(), src);
        let byte = src.match_indices(needle).nth(nth).unwrap().0;
        let pos = src[..byte].chars().count() + off;
        let (t, _) = resolve(&f, &[], pos).unwrap_or_else(|| panic!("no hover for {needle}"));
        hover_markdown(&t)
    }

    /// oakc's error messages for `src`, empty if it compiles
    fn errors(src: &str) -> String {
        oakc::compile(chisel::Source::new("a.oak", src))
            .diagnostics
            .iter()
            .map(|d| d.render())
            .collect()
    }

    #[test]
    fn section_macro_is_a_link_time_address() {
        let md = section_macro("IMAGE_END").unwrap();
        assert!(md.contains("link-time address"), "{md}");
        assert!(md.contains("K const = IMAGE_END!"), "{md}");
        assert!(md.contains("S static u32 = const { IMAGE_END! }"), "{md}");
        assert!(
            md.contains("array length") && md.contains("align(...)"),
            "{md}"
        );
        // what the hover claims, checked against the compiler
        let ok = |decl: &str| errors(&format!("{decl}\n_entry fn {{ }}\n"));
        assert_eq!(ok("K const = IMAGE_END!"), "");
        assert_eq!(ok("K const = const { IMAGE_END! >> 12 }"), "");
        assert_eq!(ok("S static u32 = const { IMAGE_END! }"), "");
        assert!(ok("S static [IMAGE_END! u8]").contains("link-time"));
        assert!(ok("S static align(IMAGE_END!) u32").contains("link-time"));
    }

    #[test]
    fn const_if_and_const_for_hover_as_the_const_forms() {
        let src = "T static [4 u32]\n_entry fn {\n  const if 1 {\n    T[0] = 1\n  }\n  if T[0] {\n    T[1] = 1\n  }\n  const for i < 4 {\n    T[i] = 0\n  }\n}\n";
        assert_eq!(errors(src), "");
        let const_if = keyword("const if").unwrap();
        let const_for = keyword("const for").unwrap();
        assert_eq!(hover(src, "const if", 0, 1), const_if);
        assert_eq!(hover(src, "if 1", 0, 0), const_if);
        assert_eq!(hover(src, "const for", 0, 1), const_for);
        assert_eq!(hover(src, "for i", 0, 0), const_for);
        assert!(const_for.contains("unrolled"), "{const_for}");
        // the runtime `if` keeps its own doc
        assert_eq!(hover(src, "if T", 0, 0), keyword("if").unwrap());
    }

    #[test]
    fn register_docs_come_from_ash_asm() {
        for r in DataRegister::ALL {
            assert!(!r.doc().trim().is_empty(), "{r:?} has no doc comment");
        }
        for r in ControlRegister::ALL {
            assert!(!r.doc().trim().is_empty(), "{r:?} has no doc comment");
        }
        let flags = register("flags");
        assert!(flags.contains("status flags"), "{flags}");
        assert!(!flags.contains("general purpose"), "{flags}");
        let cflags = register("cflags");
        assert!(
            cflags.contains("halts") && cflags.contains("interrupts"),
            "{cflags}"
        );
        let s = register("s");
        assert!(s.contains("spare") && !s.contains("general purpose"), "{s}");
        // intra-doc links become register names
        let cx = register("cx");
        assert!(cx.contains("`$cr`") && !cx.contains("[Self::"), "{cx}");
        assert!(register("CDIR").contains("page-directory"));
        assert!(register("d0").contains("data register `D0` (number 1): general purpose"));
    }

    #[test]
    fn keyword_docs_match_the_language() {
        let f = keyword("fn").unwrap();
        assert!(f.contains("let x = f(a)") && f.contains("`match`") && f.contains("`return`"));
        assert!(!f.contains("call it as a statement"), "{f}");
        let s = keyword("struct").unwrap();
        assert!(s.contains("`ptr T`") && s.contains("fn pointer"), "{s}");
        assert!(s.contains("`NAME[i].field` read"), "{s}");
        let l = keyword("let").unwrap();
        assert!(
            l.contains("any runtime expression") && l.contains("call"),
            "{l}"
        );
        // the forms the docs name compile
        let src = "P struct {\n  a: u32\n  b: ptr u8\n  c: fn(u32) u32\n}\nT static [4 P]\nf fn(a: u32) u32 {\n  let y = a\n  match y {\n    0 => return 1\n    _ => {}\n  }\n  return y\n}\ng fn(a: u32, b: u32) {\n}\n_entry fn {\n  let x = f(T[1].a) + 1\n  T[2].a = x\n  g(f(1), 2)\n  if f(x) == 0 {\n  }\n}\n";
        assert_eq!(errors(src), "");
    }

    #[test]
    fn only_triple_slash_comments_are_docs() {
        let src = "/// the answer\nA const = 42\n// B const = 1\nB const = 2\n//// separator\nC const = 3\n_entry fn {\n}\n";
        let a = hover(src, "A const", 0, 0);
        assert!(a.contains("the answer"), "{a}");
        let b = hover(src, "B const = 2", 0, 0);
        assert!(!b.contains("B const = 1"), "{b}");
        let c = hover(src, "C const", 0, 0);
        assert!(!c.contains("separator"), "{c}");
    }

    #[test]
    fn nude_and_thin_hovers_share_one_text() {
        let src = "h fn \"thin\" {\n}\n_entry fn \"nude\" {\n  h()\n}\n";
        assert!(hover(src, "h fn", 0, 0).contains(THIN));
        assert!(hover(src, "_entry", 0, 0).contains(NUDE));
        assert!(hover(src, "\"nude\"", 0, 1).contains(NUDE));
        assert!(hover(src, "\"thin\"", 0, 1).contains(THIN));
        assert!(keyword("nude").unwrap().contains(NUDE));
        assert!(keyword("thin").unwrap().contains(THIN));
    }
}
