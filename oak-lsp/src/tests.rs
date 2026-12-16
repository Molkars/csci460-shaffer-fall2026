//! Cross-module tests: hover, definition, type definition, references and
//! rename on small fixtures, plus robustness on the kernel sources and on
//! truncated or damaged copies of them.

use lsp_types::Url;

use crate::analysis::{
    FileData, Target, hover_markdown, references, rename, resolve, type_definition, valid_name,
};
use crate::completion::complete;

fn uri(name: &str) -> Url {
    Url::parse(&format!("file:///tmp/oak-lsp-tests/{name}")).unwrap()
}

/// declarations every fixture shares
const DECLS: &str = "\
usz union(u32)
E union(u32) {
  base: 20
  pad: 8
  present: 1
  rest: _
}
In struct {
  x: u8,
  y: usz,
}
C struct {
  flags: u32,
  in: In,
  arr: [3 In],
  p: ptr In,
  q: [2 ptr In],
}
BIG const = 1 << 31
SUM const = BIG + BIG
SZ const = C.$size
OFF const = C.arr.$offset
MASK const = E.base.$mask
S static C
A static [4 C]
P static ptr C
R static [4 ptr C]
T static [4 E]
H static [4 fn(u32) u32]
W static u32 = 7
/// a 64 byte aligned buffer
buf static align(64) [16 u8]
/// doubles a number
cb fn(a: u32) u32 {
  return a + a
}
mk fn(n: u32) C {
  return S
}
mkp fn() ptr C {
  return P
}
th fn \"thin\" {
}
nu fn \"nude\" {
}
/// stops the machine
halt asm {
  mov $d0, 1
  ctlw $cflags
}
";

struct Fix {
    f: FileData,
    others: Vec<FileData>,
    at: usize,
}

/// `DECLS` plus `f fn(par: C, pp: ptr C, pe: ptr [4 E]) { <body> }`, with the
/// cursor at the `|` in `body`
fn fix(body: &str) -> Fix {
    let src = format!("{DECLS}f fn(par: C, pp: ptr C, pe: ptr [4 E]) {{\n  {body}\n}}\n");
    Fix::new(&src, &[])
}

impl Fix {
    fn new(src: &str, others: &[(&str, &str)]) -> Fix {
        let at = src.find('|').expect("no cursor");
        let text = src.replace('|', "");
        let at = text[..at].chars().count();
        let o: Vec<FileData> = others
            .iter()
            .map(|(n, t)| FileData::parse(&uri(n), t))
            .collect();
        Fix {
            f: FileData::parse_with(&uri("main.oak"), &text, &o),
            others: o,
            at,
        }
    }

    fn target(&self) -> Option<(Target<'_>, (usize, usize))> {
        resolve(&self.f, &self.others, self.at)
    }

    fn hover(&self) -> String {
        self.target()
            .map(|(t, _)| hover_markdown(&t))
            .unwrap_or_default()
    }

    /// the source line a definition jumps to (trimmed)
    fn def(&self) -> Option<String> {
        let (t, _) = self.target()?;
        let (f, r): (&FileData, _) = match t {
            Target::Symbol(f, s) => (f, s.name_range),
            Target::Local(b, _) => (&self.f, b.decl),
            Target::Field(f, r, _) => (f, r),
            _ => return None,
        };
        let line = f.index.position(r.0).line;
        Some(f.index.line_text(line).trim().to_string())
    }

    fn tdef(&self) -> Option<String> {
        type_definition(&self.f, &self.others, self.at).map(|(_, s)| s.name.clone())
    }
}

fn hover(body: &str) -> String {
    fix(body).hover()
}
fn def(body: &str) -> Option<String> {
    fix(body).def()
}
fn tdef(body: &str) -> Option<String> {
    fix(body).tdef()
}

fn has(md: &str, parts: &[&str]) {
    for p in parts {
        assert!(md.contains(p), "missing {p:?} in:\n{md}");
    }
}

// ---- hover ----

#[test]
fn hover_locals_and_params() {
    let h = hover("let l = S\n  l|");
    has(&h, &["let l: C", "a copy of", "bytes", "&l"]);
    let h = hover("let l = A[1]\n  l|");
    has(&h, &["let l: C", "a copy of 48 bytes"]);
    let h = hover("let l: ptr [4 E] = 0\n  l|");
    has(
        &h,
        &[
            "let l: ptr [4 E]",
            "annotation",
            "pointer, not a copy",
            "`E` of 4 bytes",
        ],
    );
    let h = hover("let l = pp\n  l|");
    has(&h, &["let l: ptr C", "inferred", "pointer"]);
    let h = hover("let l = P + 2\n  l|");
    has(&h, &["let l: ptr C"]);
    let h = hover("let l = 0 as ptr In\n  l|");
    has(&h, &["let l: ptr In"]);
    let h = hover("let l = mk(1)\n  l|");
    has(&h, &["let l: C", "copy"]);
    let h = hover("let l = T[1]\n  l|");
    has(&h, &["let l: E", "union `E`", "bit-field"]);
    let h = hover("let l = {:C .flags = 1}\n  l|");
    has(&h, &["let l: C"]);
    let h = hover("let l = H[1]\n  l|");
    has(&h, &["let l: fn(u32) u32", "fn pointer"]);
    let h = hover("let l = cb\n  l|");
    has(&h, &["let l: fn(u32) u32"]);
    let h = hover("let l = null\n  l|");
    has(&h, &["let l: ptr opaque"]);
    let h = hover("let l = 1\n  l|");
    has(&h, &["let l: int", "4-byte slot"]);
    // at the binding itself
    let h = hover("let |l = S");
    has(&h, &["let l: C"]);
    // parameters
    let h = hover("par|");
    has(&h, &["par: C", "parameter of `f`", "by value", "48 bytes"]);
    let h = hover("pp|");
    has(&h, &["pp: ptr C", "parameter of `f`", "pointer"]);
    let h = hover("pe|");
    has(&h, &["pe: ptr [4 E]"]);
    // loop variables
    let h = hover("for i : 0 < 4 {\n    i|\n  }");
    has(&h, &["i: int (0..4)", "runtime counter"]);
    let h = hover("const for i < 3 {\n    i|\n  }");
    has(&h, &["i: int (0..3)", "compile-time", "unrolled"]);
}

#[test]
fn hover_shadowing_and_scope() {
    let src = "f fn {\n  let v = 1\n  {\n    let v = P\n    v|\n  }\n  v\n}\nP static ptr u8\n";
    let fx = Fix::new(src, &[]);
    has(&fx.hover(), &["let v: ptr u8"]);
    let src2 = src.replace("    v|\n  }\n  v\n", "    v\n  }\n  v|\n");
    has(&Fix::new(&src2, &[]).hover(), &["let v: int"]);
    // after the block ends a local from it is gone
    let src3 = "Q static u32\nf fn {\n  {\n    let Q = 1\n  }\n  Q|\n}\n";
    has(&Fix::new(src3, &[]).hover(), &["Q static u32"]);
}

#[test]
fn hover_fields() {
    let h = hover("S.fl|ags = 1");
    has(
        &h,
        &[
            "C.flags: u32",
            "size: 32 bits",
            "offset: 0 bits (byte 0)",
            "`S.flags`: `u32`",
        ],
    );
    let h = hover("A[1].arr[2].y|");
    has(
        &h,
        &[
            "In.y: usz",
            "offset: 32 bits (byte 4)",
            "`A[1].arr[2].y`: `usz`",
        ],
    );
    let h = hover("A[1].in|.y");
    has(&h, &["C.in: In", "offset: 32 bits"]);
    let h = hover("pp.p[0].x|");
    has(&h, &["In.x: u8", "`pp.p[0].x`: `u8`"]);
    let h = hover("S.q[1][0].y|");
    has(&h, &["In.y: usz"]);
    let h = hover("(0 as ptr C).fl|ags");
    has(&h, &["C.flags: u32"]);
    let h = hover("mk(1).fl|ags");
    has(&h, &["C.flags: u32"]);
    // union bit-fields
    let h = hover("T[0].ba|se = 1");
    has(
        &h,
        &[
            "E.base (20 bits)",
            "shift 12",
            "width 20",
            "`T[0].base`: `E.base (20 bits)`",
        ],
    );
    let h = hover("pe[1].pres|ent");
    has(&h, &["E.present (1 bit)", "shift 3"]);
    let h = hover("let e = T[1]\n  e.pad|");
    has(&h, &["E.pad (8 bits)", "shift 4"]);
    // type-level
    let h = hover("let a = C.arr|.$offset");
    has(
        &h,
        &[
            "C.arr: [3 In]",
            "offset: 96 bits (byte 12)",
            "size: 192 bits",
        ],
    );
    // `.field` of a literal
    let h = hover("let l = {:C .fl|ags = 1}");
    has(&h, &["C.flags: u32"]);
    let h = hover("let l = {:E .ba|se = 1}");
    has(&h, &["E.base (20 bits)"]);
    // not a member
    assert_eq!(hover("S.nope|"), "");
}

#[test]
fn hover_types_statics_consts_fns() {
    // types: size, align, a field table
    let h = hover("let a = C|.$size");
    has(
        &h,
        &[
            "C struct { flags: u32",
            "size 48 bytes",
            "aligned to 4",
            "| `arr` | `[3 In]` | 12 | 24 |",
        ],
    );
    let h = hover("let a = E|.$bits");
    has(
        &h,
        &[
            "E union(u32)",
            "size 32 bits",
            "| `base` | 20 | 12 | `0xfffff000` |",
        ],
    );
    let h = hover("let a = In|.$size");
    has(&h, &["size 8 bytes"]);
    // statics
    let h = hover("buf| = 1");
    has(
        &h,
        &[
            "buf static align(64) [16 u8]",
            "size 16 bytes",
            "aligned to 64",
            "`.bss`",
            "16 elements",
            "buf.$len",
            "a 64 byte aligned buffer",
        ],
    );
    let h = hover("W| = 1");
    has(&h, &["W static u32 = 7", "size 4 bytes", "`.data`"]);
    let h = hover("let a = @S|");
    has(&h, &["S static C", "size 48 bytes"]);
    let h = hover("T|[0] = 1");
    has(&h, &["T static [4 E]", "size 16 bytes"]);
    // consts, folded as unsigned 32-bit
    let h = hover("let a = BIG|");
    has(&h, &["BIG const = 1 << 31", "2147483648", "0x80000000"]);
    let h = hover("let a = SUM|");
    has(&h, &["value: `0`"]);
    let h = hover("let a = SZ|");
    has(&h, &["value: `48`"]);
    let h = hover("let a = OFF|");
    has(&h, &["value: `12`"]);
    let h = hover("let a = MASK|");
    has(&h, &["value: `4294963200`", "0xfffff000"]);
    // fns
    let h = hover("cb|(1)");
    has(&h, &["cb fn(a: u32) u32", "doubles a number", "plain fn"]);
    let h = hover("th|()");
    has(&h, &["th fn \"thin\"", "no frame"]);
    let h = hover("nu|()");
    has(&h, &["nu fn \"nude\"", "no calling convention"]);
    let h = hover("let l = mk|(1)");
    has(&h, &["mk fn(n: u32) C"]);
    let h = hover("let l = mkp|()");
    has(&h, &["mkp fn ptr C"]);
    // a fn name used as a value
    let h = hover("H[0] = cb|");
    has(&h, &["cb fn(a: u32) u32"]);
    // asm functions and their macros
    let h = hover("halt|!");
    has(
        &h,
        &[
            "halt asm",
            "mov $d0, 1",
            "ctlw $cflags",
            "stops the machine",
            "expands to this",
        ],
    );
    // types in annotations
    let h = hover("let l: ptr C| = 0");
    has(&h, &["C struct"]);
    let h = hover("let l: u|8 = 0");
    has(&h, &["unsigned 8-bit"]);
}

#[test]
fn hover_properties_and_keywords() {
    has(&hover("let a = C.$si|ze"), &["C.$size = 48"]);
    has(&hover("let a = C.$al|ign"), &["C.$align = 4"]);
    has(&hover("let a = C.arr.$off|set"), &["C.arr.$offset = 12"]);
    has(&hover("let a = C.arr.$si|ze"), &["C.arr.$size = 24"]);
    has(&hover("let a = E.$si|ze"), &["E.$size = 4"]);
    has(
        &hover("let a = E.base.$ma|sk"),
        &["E.base.$mask = 4294963200"],
    );
    has(&hover("let a = E.base.$sh|ift"), &["E.base.$shift = 12"]);
    has(&hover("let a = E.base.$wi|dth"), &["= 20"]);
    has(&hover("let a = E.base.$ma|x"), &["= 1048575"]);
    has(&hover("let a = buf.$le|n"), &["buf.$len = 16"]);
    has(&hover("let a = buf.$si|ze"), &["buf.$size = 16"]);
    has(&hover("let a = u16.$si|ze"), &["u16.$size = 2"]);
    has(&hover("let a = \"abc\".$le|n"), &["length in bytes"]);
    // not a property of a local
    assert_eq!(hover("let q = 1\n  q.$si|ze"), "");
    // keywords
    has(&hover("|let q = 1"), &["declares a local"]);
    has(&hover("let q = nu|ll"), &["zero pointer"]);
    has(&hover("let q = 1 |as u8"), &["converts a word"]);
    has(&hover("let q = de|ref pp"), &["reads the word"]);
    has(&hover("whi|le 1 {\n  }"), &["repeats the body while"]);
    has(
        &hover("|loop {\n  break\n  }"),
        &["repeats the body forever"],
    );
    has(&hover("loop {\n  con|tinue\n  }"), &["next pass"]);
    has(&hover("mat|ch (1) {\n    _ => cb(1)\n  }"), &["first arm"]);
    has(
        &hover("match (1) {\n    |_ => cb(1)\n  }"),
        &["every other value"],
    );
    has(
        &hover("if 1 {\n  } el|se if 2 {\n  }"),
        &["branch of an `if`"],
    );
}

#[test]
fn hover_unknown_is_empty_and_tolerant() {
    assert_eq!(hover("zzz|"), "");
    assert_eq!(hover("zzz.fl|ags"), "");
    assert_eq!(hover("par.nope.q|"), "");
    // mid-edit: the rest of the file still resolves
    let src = format!(
        "{DECLS}f fn(par: C) {{\n  let q = \n  par.|flags = (\n}}\ng fn {{\n  let k = A[1]\n  k\n}}\n"
    );
    assert!(Fix::new(&src, &[]).hover().contains("C.flags"));
    let src = format!(
        "{DECLS}f fn(par: C) {{\n  let q = \n  par.flags = (\n}}\ng fn {{\n  let k = A[1]\n  k|\n}}\n"
    );
    assert!(Fix::new(&src, &[]).hover().contains("let k: C"));
}

// ---- definition ----

#[test]
fn definition_locals_and_params() {
    assert_eq!(def("let l = S\n  l|").as_deref(), Some("let l = S"));
    assert_eq!(
        def("par|.flags").as_deref(),
        Some("f fn(par: C, pp: ptr C, pe: ptr [4 E]) {")
    );
    assert_eq!(
        def("for i : 0 < 4 {\n    S.flags = i|\n  }").as_deref(),
        Some("for i : 0 < 4 {")
    );
    assert_eq!(
        def("const for i < 4 {\n    A[i|].flags = 1\n  }").as_deref(),
        Some("const for i < 4 {")
    );
    // shadowing: the innermost
    let src = "f fn {\n  let v = 1\n  {\n    let v = 2\n    v|\n  }\n}\n";
    assert_eq!(Fix::new(src, &[]).def().as_deref(), Some("let v = 2"));
    let src = "f fn {\n  let v = 1\n  {\n    let v = 2\n  }\n  v|\n}\n";
    assert_eq!(Fix::new(src, &[]).def().as_deref(), Some("let v = 1"));
    // the initializer sees the old one
    let src = "f fn {\n  let v = 1\n  let v = v| + 1\n}\n";
    assert_eq!(Fix::new(src, &[]).def().as_deref(), Some("let v = 1"));
}

#[test]
fn definition_fields_through_chains() {
    let y = Some("y: usz,");
    assert_eq!(def("A[1].arr[2].y|").as_deref(), y);
    assert_eq!(def("S.in.y|").as_deref(), y);
    assert_eq!(def("pp.p[0].y|").as_deref(), y);
    assert_eq!(def("pp.q[1][0].y|").as_deref(), y);
    assert_eq!(def("R[1][0].fl|ags").as_deref(), Some("flags: u32,"));
    assert_eq!(def("P[0].arr[1].y|").as_deref(), y);
    assert_eq!(def("(0 as ptr In).y|").as_deref(), y);
    assert_eq!(def("(par.p).y|").as_deref(), y);
    assert_eq!(def("mk(1).in.y|").as_deref(), y);
    assert_eq!(def("mkp().in.y|").as_deref(), y);
    assert_eq!(def("let l: ptr C = 0\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l: ptr [2 C] = 0\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = 0 as ptr C\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = &A[1]\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = &A[1].in\n  l.y|").as_deref(), y);
    assert_eq!(def("let l = A[1]\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = mk(1)\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = P + 1\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = deref pp\n  l.in.y|").as_deref(), y);
    assert_eq!(def("let l = {:C .flags = 1}\n  l.in.y|").as_deref(), y);
    assert_eq!(def("par.in.y|").as_deref(), y);
    assert_eq!(def("deref pp.in.y|").as_deref(), y);
    assert_eq!(def("let l = pp.q[1]\n  l[0].y|").as_deref(), y);
    // the middle of the chain
    assert_eq!(def("A[1].in|.y").as_deref(), Some("in: In,"));
    assert_eq!(def("A[1].ar|r[2].y").as_deref(), Some("arr: [3 In],"));
    // union bit-fields
    assert_eq!(def("T[0].ba|se").as_deref(), Some("base: 20"));
    assert_eq!(def("pe[1].pres|ent").as_deref(), Some("present: 1"));
    assert_eq!(def("let e = T[1]\n  e.pad|").as_deref(), Some("pad: 8"));
    assert_eq!(def("let e: E = 0\n  e.pad|").as_deref(), Some("pad: 8"));
    // through a static pointer, which the compiler would reject, still jumps
    assert_eq!(def("P.fl|ags").as_deref(), Some("flags: u32,"));
    // a literal's field
    assert_eq!(def("let l = {:C .in = {:In .y| = 1}}").as_deref(), y);
    assert_eq!(def("let l = {:E .ba|se = 1}").as_deref(), Some("base: 20"));
    // `Type.field.$prop`
    assert_eq!(
        def("let a = C.arr|.$offset").as_deref(),
        Some("arr: [3 In],")
    );
    assert_eq!(def("let a = E.ba|se.$mask").as_deref(), Some("base: 20"));
}

#[test]
fn definition_declarations() {
    assert_eq!(def("S|.flags = 1").as_deref(), Some("S static C"));
    assert_eq!(def("let p = @S|").as_deref(), Some("S static C"));
    assert_eq!(def("let p = BIG|").as_deref(), Some("BIG const = 1 << 31"));
    assert_eq!(def("cb|(1)").as_deref(), Some("cb fn(a: u32) u32 {"));
    assert_eq!(def("H[0] = cb|").as_deref(), Some("cb fn(a: u32) u32 {"));
    assert_eq!(def("halt|!").as_deref(), Some("halt asm {"));
    assert_eq!(def("let a = C|.$size").as_deref(), Some("C struct {"));
    assert_eq!(
        def("let a = E|.base.$mask").as_deref(),
        Some("E union(u32) {")
    );
    assert_eq!(def("let l: C| = S").as_deref(), Some("C struct {"));
    assert_eq!(def("let l: ptr In| = 0").as_deref(), Some("In struct {"));
    assert_eq!(
        def("let l = {:C| .flags = 1}").as_deref(),
        Some("C struct {")
    );
    assert_eq!(def("let l = 0 as ptr In|").as_deref(), Some("In struct {"));
    // not a declaration
    assert_eq!(def("let a = C.$si|ze"), None);
    assert_eq!(def("let a = u8|"), None);
    // a field name at its declaration resolves to itself
    let src = "C struct {\n  fl|ags: u32,\n}\n";
    assert_eq!(Fix::new(src, &[]).def().as_deref(), Some("flags: u32,"));
}

#[test]
fn definition_across_files() {
    let core = "usz union(u32)\nC struct {\n  flags: usz,\n}\nG static C\nh fn {\n}\n";
    let src = "f fn {\n  G|.flags = 1\n  G.fl|ags = 2\n  h|()\n}\n";
    let fx = Fix::new(src, &[("core.oak", core)]);
    assert_eq!(fx.def().as_deref(), Some("G static C"));
    let (t, _) = fx.target().unwrap();
    let Target::Symbol(f, _) = t else { panic!() };
    assert_eq!(f.uri, uri("core.oak"));
    let src2 = src.replace("G|.flags", "G.flags");
    let fx = Fix::new(&src2, &[("core.oak", core)]);
    assert_eq!(fx.def().as_deref(), Some("flags: usz,"));
    assert_eq!(fx.tdef().as_deref(), Some("usz"));
    let fx = Fix::new(
        &src.replace("h|()", "h()").replace("G|.", "G."),
        &[("core.oak", core)],
    );
    assert_eq!(fx.def().as_deref(), Some("flags: usz,"));
}

// ---- type definition ----

#[test]
fn type_definition_matrix() {
    for (body, want) in [
        // locals
        ("let l = S\n  l|", Some("C")),
        ("let l = A[1]\n  l|", Some("C")),
        ("let l: ptr [4 E] = 0\n  l|", Some("E")),
        ("let |l: ptr [4 E] = 0", Some("E")),
        ("let l = pp\n  l|", Some("C")),
        ("let l = mk(1)\n  l|", Some("C")),
        ("let l = 0 as ptr In\n  l|", Some("In")),
        ("let l = &S.in\n  l|", Some("In")),
        ("let l = T[1]\n  l|", Some("E")),
        ("let l = 1\n  l|", None),
        ("let l: u8 = 1\n  l|", None),
        // params
        ("par|", Some("C")),
        ("pp|", Some("C")),
        ("pe|", Some("E")),
        // statics
        ("S|.flags = 1", Some("C")),
        ("A|[1].flags = 1", Some("C")),
        ("P|", Some("C")),
        ("R|", Some("C")),
        ("T|", Some("E")),
        ("W|", None),
        ("let l = @S|", Some("C")),
        // fields
        ("S.in|", Some("In")),
        ("S.arr|", Some("In")),
        ("S.p|", Some("In")),
        ("S.q|", Some("In")),
        ("S.in.y|", Some("usz")),
        ("S.flags|", None),
        ("A[1].arr[0].y|", Some("usz")),
        ("T[1].base|", None),
        ("pp.in|", Some("In")),
        // fns and calls
        ("mk|(1)", Some("C")),
        ("mkp|()", Some("C")),
        ("cb|(1)", None),
        ("mk(1).in|", Some("In")),
        ("H|", None),
        // casts and literals
        ("let l = (0 as ptr C).in|", Some("In")),
        ("let l = {:C| .flags = 1}", Some("C")),
        ("let l = {:C .in| = {:In .y = 1}}", Some("In")),
        // types name themselves
        ("let a = C|.$size", Some("C")),
        ("let l: ptr In| = 0", Some("In")),
        ("let a = C.arr|.$offset", Some("In")),
        ("let a = E|.base.$mask", Some("E")),
        ("let a = u8|", None),
    ] {
        assert_eq!(tdef(body).as_deref(), want, "{body}");
    }
    // a field at its declaration
    let src = "In struct {\n  x: u8,\n}\nC struct {\n  i|n: In,\n}\n";
    assert_eq!(Fix::new(src, &[]).tdef().as_deref(), Some("In"));
}

// ---- references and rename ----

fn refs(body: &str) -> Vec<(usize, String)> {
    let fx = fix(body);
    let mut v: Vec<_> = references(&fx.f, &fx.others, fx.at)
        .unwrap_or_default()
        .into_iter()
        .map(|(fi, r)| {
            let f = if fi == 0 { &fx.f } else { &fx.others[fi - 1] };
            (f.index.position(r.0).line as usize, f.text(r))
        })
        .collect();
    v.sort();
    v
}

#[test]
fn references_of_locals_symbols_and_fields() {
    // a local: only its scope, not a shadowing one
    let src = "f fn {\n  let v = 1\n  v = v + 1\n  {\n    let v = 2\n    v += 1\n  }\n  v|\n}\n";
    let fx = Fix::new(src, &[]);
    let r = references(&fx.f, &fx.others, fx.at).unwrap();
    let lines: Vec<u32> = r
        .iter()
        .map(|(_, r)| fx.f.index.position(r.0).line)
        .collect();
    assert_eq!(lines, [1, 2, 2, 7]);
    // a static
    let r = refs("S|.flags = 1\n  let a = S.in");
    let count = r.iter().filter(|(_, t)| t == "S").count();
    assert_eq!(count, 4, "{r:?}");
    // a field
    let r = refs("S.in|.y = 1\n  A[2].in.x = 1\n  pp.in.y = 2");
    let ins = r.iter().filter(|(l, _)| *l > 40).count();
    assert_eq!(ins, 3, "{r:?}");
    assert!(r.iter().any(|(_, t)| t == "in"), "{r:?}");
    // the `y` of `In` is not the `y` of anything else
    let r = refs("S.in.y| = 1\n  S.in.x = 1");
    let ys = r.iter().filter(|(_, t)| t == "y").count();
    assert_eq!(ys, 2, "{r:?}");
    // keywords have none
    assert!(refs("lo|op {\n  }").is_empty());
}

/// the texts of a rename's edits, per file name
fn renamed(
    file: &FileData,
    others: &[FileData],
    open: &[(FileData, Vec<FileData>)],
    at: usize,
    to: &str,
) -> Result<Vec<(String, usize)>, String> {
    let edits = rename(file, others, open, at, to)?.unwrap_or_default();
    let mut per: Vec<(String, usize)> = Vec::new();
    for (f, _) in edits {
        let n = f.uri.path().rsplit('/').next().unwrap().to_string();
        match per.iter_mut().find(|(p, _)| *p == n) {
            Some(e) => e.1 += 1,
            None => per.push((n, 1)),
        }
    }
    per.sort();
    Ok(per)
}

#[test]
fn rename_validity_follows_the_parser() {
    // `report` and `null` are names to the parser
    for ok in ["x", "_y", "report", "null", "loop2"] {
        assert!(valid_name(ok), "{ok}");
    }
    for bad in [
        "", "1x", "a b", "a.b", "$d0", "fn", "static", "struct", "union", "asm", "if", "else",
        "const", "as", "loop", "while", "for", "break", "continue", "return", "let", "match",
        "deref", "u8", "u32", "ptr", "int", "any", "opaque",
    ] {
        assert!(!valid_name(bad), "{bad}");
    }
    for k in ash_asm::lang::RESERVED {
        assert!(!valid_name(k), "{k}");
    }
    let fx = fix("let v| = 1\n  v = v + 1");
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "loop").is_err());
    assert_eq!(
        renamed(&fx.f, &fx.others, &[], fx.at, "report").unwrap(),
        [("main.oak".to_string(), 3)]
    );
}

#[test]
fn rename_refuses_collisions() {
    // a local: another local of the new name in scope
    let fx = fix("let v| = 1\n  let w = 2\n  v = w");
    let e = rename(&fx.f, &fx.others, &[], fx.at, "w").err().unwrap();
    assert!(e.contains("already"), "{e}");
    // ...but one in a scope that does not overlap is fine
    let fx = fix("{\n    let w = 2\n  }\n  let v| = 1\n  v = 3");
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "w").is_ok());
    // a local may shadow a declaration it does not use
    let fx = fix("let v| = 1\n  v = 2");
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "W").is_ok());
    // not one it uses
    let fx = fix("let v| = 1\n  v = W");
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "W").is_err());
    // a declaration: another declaration of the name
    let fx = fix("W| = 1");
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "BIG").is_err());
    // a local where the declaration is used would capture it
    let fx = fix("let q = 1\n  W| = q");
    let e = rename(&fx.f, &fx.others, &[], fx.at, "q").err().unwrap();
    assert!(e.contains("local"), "{e}");
    // a field: a sibling field
    let fx = fix("S.fl|ags = 1");
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "arr").is_err());
    assert!(rename(&fx.f, &fx.others, &[], fx.at, "x").is_ok());
}

#[test]
fn rename_of_a_core_symbol_edits_every_open_file() {
    let core_src = "G static u32\nK const = 1\n";
    let cp = || FileData::parse(&uri("core.oak"), core_src);
    let core = cp();
    let a_src = "f fn {\n  G = K\n  G = 2\n}\n";
    let b_src = "g fn {\n  G = 3\n}\n";
    let lone_src = "G static u8\nh fn {\n  G = 4\n}\n";
    let parsed = |n: &str, t: &str| FileData::parse_with(&uri(n), t, &[cp()]);
    let a = parsed("a.oak", a_src);
    let open = vec![
        (parsed("b.oak", b_src), vec![cp()]),
        // has its own `G` and does not import core.oak
        (FileData::parse(&uri("lone.oak"), lone_src), vec![]),
    ];
    let at = a_src.find("G =").unwrap();
    let got = renamed(&a, std::slice::from_ref(&core), &open, at, "GG").unwrap();
    assert_eq!(
        got,
        [
            ("a.oak".to_string(), 2),
            ("b.oak".to_string(), 1),
            ("core.oak".to_string(), 1)
        ]
    );
    // from core.oak itself, with the users open
    let open2 = vec![
        (parsed("a.oak", a_src), vec![cp()]),
        (parsed("b.oak", b_src), vec![cp()]),
    ];
    let got = renamed(&core, &[], &open2, 0, "GG").unwrap();
    assert_eq!(
        got,
        [
            ("a.oak".to_string(), 2),
            ("b.oak".to_string(), 1),
            ("core.oak".to_string(), 1)
        ]
    );
    // a declaration of an open user collides
    let open3 = vec![(
        parsed("c.oak", "Z static u32\nk fn {\n  G = 1\n}\n"),
        vec![cp()],
    )];
    assert!(rename(&core, &[], &open3, 0, "Z").is_err());
    // a symbol of the open file is not renamed elsewhere
    let at = lone_src.find("G =").unwrap();
    let lone = FileData::parse(&uri("lone.oak"), lone_src);
    let open4 = vec![(parsed("a.oak", a_src), vec![cp()])];
    assert_eq!(
        renamed(&lone, &[], &open4, at, "GG").unwrap(),
        [("lone.oak".to_string(), 2)]
    );
}

// ---- robustness ----

const OS: &str = include_str!("../../os/os.oak");
const CORE: &str = include_str!("../../os/core.oak");
const SHELL: &str = include_str!("../../os/shell.oak");

/// every query kind at `at`
fn all_queries(f: &FileData, others: &[FileData], at: usize) {
    if let Some((t, _)) = resolve(f, others, at) {
        let _ = hover_markdown(&t);
    }
    let _ = type_definition(f, others, at);
    let _ = complete(f, others, at);
}

fn parse_pair(os: &str, core: &str) -> (FileData, Vec<FileData>) {
    let c = vec![FileData::parse(&uri("core.oak"), core)];
    (FileData::parse_with(&uri("os.oak"), os, &c), c)
}

#[test]
fn every_query_at_every_token_of_the_kernel_sources() {
    for (name, text) in [("os", OS), ("core", CORE), ("shell", SHELL)] {
        let (f, others) = if name == "core" {
            (FileData::parse(&uri("core.oak"), text), vec![])
        } else {
            parse_pair(text, CORE)
        };
        assert!(!f.toks.is_empty());
        for t in &f.toks {
            let (s, e) = (t.span.start.index, t.span.end.index);
            for at in [s, s + (e - s) / 2, e] {
                all_queries(&f, &others, at);
            }
        }
        // every char position too, for the smaller files
        if text.len() < 1500 {
            for at in 0..=f.index.len() {
                all_queries(&f, &others, at);
            }
        }
        // references and the like on a sample of tokens
        for (i, t) in f.toks.iter().enumerate().filter(|(i, _)| i % 11 == 0) {
            let _ = references(&f, &others, t.span.start.index);
            let _ = i;
        }
    }
}

/// queries at a handful of places in `text`: the end, and some tokens
fn probe(text: &str) {
    let (f, others) = parse_pair(text, CORE);
    let n = f.index.len();
    all_queries(&f, &others, n);
    let k = f.toks.len();
    for i in [
        0,
        k / 4,
        k / 2,
        3 * k / 4,
        k.saturating_sub(2),
        k.saturating_sub(1),
    ] {
        if let Some(t) = f.toks.get(i) {
            all_queries(&f, &others, t.span.start.index);
            all_queries(&f, &others, t.span.end.index);
        }
    }
}

#[test]
fn truncated_kernel_sources_never_panic() {
    // at every line
    let mut offset = 0;
    for line in OS.split_inclusive('\n') {
        offset += line.len();
        probe(&OS[..offset]);
    }
    // and at every 7th byte, on a char boundary
    let mut at = 0;
    while at < OS.len() {
        let mut b = at;
        while !OS.is_char_boundary(b) {
            b += 1;
        }
        probe(&OS[..b]);
        at += 7;
    }
    // the same for the shell and the core
    for text in [SHELL, CORE] {
        let mut at = 0;
        while at < text.len() {
            let mut b = at;
            while !text.is_char_boundary(b) {
                b += 1;
            }
            let (f, others) = (FileData::parse(&uri("x.oak"), &text[..b]), vec![]);
            all_queries(&f, &others, f.index.len());
            at += 13;
        }
    }
}

#[test]
fn damaged_kernel_sources_never_panic() {
    // drop each line in turn, and break each line with a stray bracket
    let lines: Vec<&str> = OS.split_inclusive('\n').collect();
    for i in (0..lines.len()).step_by(3) {
        let without: String = lines
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, l)| *l)
            .collect();
        probe(&without);
        for bad in ["{", ")", "[", "."] {
            let mut v = lines.clone();
            let broken = format!("{}{bad}\n", lines[i].trim_end());
            v[i] = &broken;
            probe(&v.concat());
        }
    }
}

#[test]
fn completion_everywhere_in_a_fixture_never_panics() {
    let src = format!(
        "{DECLS}f fn(par: C, pp: ptr C) {{\n  let a = pp.in.y\n  for i : 0 < 4 {{\n    A[i].arr[1].x = 1\n  }}\n  match (a) {{\n    0..4 => cb(1)\n    _ => halt!\n  }}\n  asm {{ mov $d0, @S }}\n}}\n"
    );
    let f = FileData::parse(&uri("x.oak"), &src);
    for at in 0..=f.index.len() {
        all_queries(&f, &[], at);
    }
}

/// what oakc makes of `src`: its errors (rendered) and analysis
fn oakc_of(src: &str) -> (String, oakc::Analysis) {
    let a = oakc::analyze(chisel::Source::new("a.oak", src), &[]);
    let errors = a
        .diagnostics
        .iter()
        .filter(|d| !d.is_warning())
        .map(|d| d.render())
        .collect();
    (errors, a)
}

#[test]
fn the_shared_fixture_is_valid_oak() {
    let (errors, _) = oakc_of(&format!("{DECLS}_entry fn {{ }}\n"));
    assert_eq!(errors, "");
}

/// I6: nested member paths and member `$len` fold, as in oakc
#[test]
fn nested_member_paths_and_member_len() {
    let decls = "I struct { x: u8, y: u32 }\nO struct { a: [3 u16], i: I }\n";
    let src = format!(
        "{decls}K const = O.i.y.$offset\nL const = O.a.$len\n_entry fn {{\n  let k = O.i.y.$offset + O.a.$len\n}}\n"
    );
    let (errors, a) = oakc_of(&src);
    assert_eq!(errors, "");
    let f = FileData::parse(&uri("main.oak"), &src);
    for k in ["K", "L"] {
        assert_eq!(f.symbol(k).unwrap().value.as_ref(), a.consts.get(k), "{k}");
    }
    assert_eq!(a.consts["K"], oakc::Value::Int(12));
    assert_eq!(a.consts["L"], oakc::Value::Int(3));

    let at = |needle: &str, off: usize| {
        let byte = src.rfind(needle).unwrap() + off;
        src[..byte].chars().count()
    };
    let hover = |pos| {
        resolve(&f, &[], pos)
            .map(|(t, _)| hover_markdown(&t))
            .unwrap_or_default()
    };
    has(&hover(at("$offset", 1)), &["O.i.y.$offset = 12"]);
    has(&hover(at("$len", 1)), &["O.a.$len = 3"]);
    // the inner field resolves to its declaration
    has(&hover(at("y.$offset", 0)), &["I.y"]);

    let labels = |text: &str| {
        let src = format!("{decls}_entry fn {{\n  let k = {text}\n}}\n");
        let f = FileData::parse(&uri("main.oak"), &src);
        let at = src.find(text).unwrap() + text.len();
        let at = src[..at].chars().count();
        complete(&f, &[], at)
            .into_iter()
            .map(|c| c.label)
            .collect::<Vec<_>>()
    };
    let l = labels("O.a.$");
    assert!(l.iter().any(|x| x == "$len"), "{l:?}");
    let l = labels("O.i.$");
    assert!(!l.iter().any(|x| x == "$len"), "{l:?}");
    let l = labels("O.i.");
    assert!(
        l.iter().any(|x| x == "y") && l.iter().any(|x| x == "$offset"),
        "{l:?}"
    );
}

/// I11: const values agree with oakc, including the ones it rejects
#[test]
fn const_values_agree_with_oakc() {
    let cases = [
        ("0x1_0000_0000", None),
        ("1 << 32", None),
        ("1 << 31", Some(0x8000_0000)),
        ("null", Some(0)),
        ("\"abc\".$len", Some(3)),
        ("-1", Some(0xFFFF_FFFF)),
        ("U.$size", None),
        ("V.$bits", Some(16)),
        ("B.$size", Some(4096)),
    ];
    for (expr, want) in cases {
        let src = format!(
            "U union(u32) {{ a: 4 }}\nV union(u16) {{ a: 4, b: _ }}\nB static [4096 u8]\nK const = {expr}\n_entry fn {{ }}\n"
        );
        let (errors, a) = oakc_of(&src);
        let f = FileData::parse(&uri("main.oak"), &src);
        let k = f.symbol("K").unwrap();
        assert_eq!(k.value.as_ref(), a.consts.get("K"), "{expr}");
        assert_eq!(k.value, want.map(oakc::Value::Int), "{expr}: {errors}");
        // oakc rejects `K` (or the union it uses) exactly when it has no value
        let rejected = errors.contains("a.oak:4:") || expr.starts_with("U.");
        assert_eq!(rejected, want.is_none(), "{expr}: {errors}");
    }
    // a union without its `_` filler has no layout, as oakc rejects it
    let src = "U union(u32) { a: 4 }\n";
    assert!(
        FileData::parse(&uri("main.oak"), src)
            .symbol("U")
            .unwrap()
            .layout
            .is_none()
    );
}

/// static placement comes from oakc: the section, `align(N)` and the page
/// rule for whole-page arrays
#[test]
fn static_placement_is_oakcs() {
    let src = "PT static [1024 u32]\nB static align(64) [16 u8]\nW static u16 = 7\nZ static u32\n";
    let (errors, a) = oakc_of(src);
    assert_eq!(errors, "");
    let f = FileData::parse(&uri("main.oak"), src);
    let facts = |n: &str| f.symbol(n).unwrap().facts.clone();
    assert_eq!(a.statics["PT"].align, 4096);
    has(
        &facts("PT"),
        &[
            "size 4096 bytes",
            "aligned to 4096",
            "`.bss`",
            "(1024 elements)",
        ],
    );
    has(&facts("B"), &["size 16 bytes", "aligned to 64", "`.bss`"]);
    has(&facts("W"), &["size 2 bytes", "aligned to 2", "`.data`"]);
    has(&facts("Z"), &["size 4 bytes", "aligned to 4", "`.bss`"]);
    assert_eq!(f.symbol("PT").unwrap().len, Some(1024));
}
