//! Mutation tests of the language semantics (principle 5 of
//! docs/principles-review.md).
//!
//! Small programs are generated from templates: an operation, its operands,
//! the phase it is computed in (`const`, `const { }`, a static initializer,
//! run time), the width it is stored at and the kind of fn it is in. Each is
//! compiled, run on the emulator, and its result checked against a u32
//! reference evaluator (spec DN-6) and against the other phases: the same text
//! gives the same value in every phase.
//!
//! Known bugs and gaps are listed in `KNOWN`, each tagged with its id in the
//! review. A mismatch not covered there fails the test; so does an entry that
//! no longer fails anything, so it is removed when its bug is fixed.
//!
//! `OAK_SEED` and `OAK_CASES` widen the search locally.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use ash_asm::DataRegister::{PC, SP};
use chisel::Source;

/// where a program writes its result
const OUT: u32 = 0x20000;
const SENTINEL: u32 = 0xDEAD_BEEF;
const STEPS: u32 = 200_000;

#[derive(Clone, Debug, PartialEq)]
enum Out {
    Val(u32),
    /// the title of the first compile error
    Err(String),
    Trap(String),
    NoWrite,
    NoHalt,
}

/// what the semantics say a program does
#[derive(Clone, Debug)]
enum Want {
    Val(u32),
    /// a compile error whose title contains this
    Err(&'static str),
}

fn run(src: &str) -> Out {
    let o = oakc::compile_bin(Source::new("t.oak", src));
    let Some(bytes) = o.bytes else {
        let title = o.diagnostics.iter().find(|d| !d.is_warning()).and_then(|d| d.get_title());
        return Out::Err(title.unwrap_or("").to_string());
    };
    let bin = ash_asm::binary::Binary::decode(&bytes).unwrap();
    let mut emu = ash_emulator::Emulator::new(0x40000).unwrap();
    emu[PC] = bin.load_into(&mut emu.memory).unwrap();
    emu[SP] = 0x30000;
    emu.write_word(OUT, SENTINEL).unwrap();
    for _ in 0..STEPS {
        match emu.load_and_execute() {
            Ok(()) => {}
            Err(ash_emulator::Control::Halt) => {
                let w = emu.read_word(OUT).unwrap();
                return if w == SENTINEL { Out::NoWrite } else { Out::Val(w) };
            }
            Err(e) => return Out::Trap(format!("{e:?}")),
        }
    }
    Out::NoHalt
}

const PRELUDE: &str = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\nid fn(n: u32) u32 {\n  return n\n}\n";

/// `decls`, then an `_entry` that runs `body` with `R` pointing at the result
fn prog(decls: &str, body: &str) -> String {
    format!("{PRELUDE}{decls}_entry fn {{\n  let R = {OUT:#x} as ptr u32\n{body}\n  halt!\n}}\n")
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u32) as usize]
    }
    /// an operand, biased to the edges of the u8/u16/u32 and signed ranges
    fn val(&mut self) -> u32 {
        const EDGE: [u32; 14] = [
            0, 1, 2, 3, 0x7F, 0x80, 0xFF, 0x100, 0xFFFF, 0x1_0000, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFE, 0xFFFF_FFFF,
        ];
        match self.below(3) {
            0 => self.pick(&EDGE),
            1 => self.below(300),
            _ => self.next() ^ (self.next() << 16),
        }
    }
    /// `v` as a decimal or hex literal
    fn lit(&mut self, v: u32) -> String {
        if self.below(2) == 0 { format!("{v:#x}") } else { v.to_string() }
    }
}

const BINARY: [&str; 16] = ["+", "-", "&", "|", "^", "<<", ">>", "*", "/", "%", "==", "!=", "<", "<=", ">", ">="];
const COMPOUND: [&str; 10] = ["+", "-", "&", "|", "^", "<<", ">>", "*", "/", "%"];
const COMPARE: [&str; 6] = ["==", "!=", "<", "<=", ">", ">="];
const WIDTHS: [(&str, u32); 2] = [("u8", 0xFF), ("u16", 0xFFFF)];

/// the integer semantics (spec DN-6): unsigned 32-bit, wrapping
fn eval(op: &str, a: u32, b: u32) -> Result<u32, &'static str> {
    Ok(match op {
        "+" => a.wrapping_add(b),
        "-" => a.wrapping_sub(b),
        "&" => a & b,
        "|" => a | b,
        "^" => a ^ b,
        "*" => a.wrapping_mul(b),
        "<<" | ">>" if b > 31 => return Err("shift"),
        "<<" => a << b,
        ">>" => a >> b,
        "/" | "%" if b == 0 => return Err("division by zero"),
        "/" => a / b,
        "%" => a % b,
        "==" => (a == b) as u32,
        "!=" => (a != b) as u32,
        "<" => (a < b) as u32,
        "<=" => (a <= b) as u32,
        ">" => (a > b) as u32,
        ">=" => (a >= b) as u32,
        _ => unreachable!("{op}"),
    })
}

/// one generated program
struct Case {
    /// the relation it checks, e.g. `phase`, `width`, `ptr`
    rel: &'static str,
    /// how the operation is spelled: its phase or position
    form: &'static str,
    op: &'static str,
    /// the storage type involved, or ""
    ty: &'static str,
    src: String,
    want: Want,
}

/// A known bug or gap: `matches` picks the cases it covers and the wrong
/// outcome they are known to have, so a known gap cannot hide a different
/// failure. Each entry must catch at least one failure, or it is stale.
struct Known {
    id: &'static str,
    why: &'static str,
    matches: fn(&Case, &Out) -> bool,
}

fn err_has(got: &Out, s: &str) -> bool {
    matches!(got, Out::Err(e) if e.contains(s))
}

fn wrong_value(got: &Out) -> bool {
    matches!(got, Out::Val(_))
}

const RUNTIME_FORMS: [&str; 9] =
    ["let-let", "let-id", "run-imm", "imm-run", "statics", "nested", "let-result", "if-cond", "as-run"];

fn runtime(c: &Case) -> bool {
    RUNTIME_FORMS.contains(&c.form) || c.form.starts_with("compound") || c.rel == "width" && c.form != "as-const" && c.form != "static-init"
}

const KNOWN: &[Known] = &[
    Known {
        id: "P3 mul/div",
        why: "run-time `* / %` only by a compile-time power of two",
        matches: |c, got| ["*", "/", "%"].contains(&c.op) && runtime(c) && err_has(got, "power of two"),
    },
    Known {
        id: "P3 /= %=",
        why: "`/=` and `%=` do not parse",
        matches: |c, got| ["/", "%"].contains(&c.op) && c.form.starts_with("compound") && err_has(got, "found `=`"),
    },
    Known {
        id: "P3 neg",
        why: "run-time unary `-` is rejected",
        matches: |c, got| c.op == "unary-" && c.form == "let-id" && err_has(got, "unary `-`"),
    },
    Known {
        id: "P2 const-block-compare",
        why: "`const { }` has no comparisons or `!` (spec 6.2)",
        matches: |c, got| {
            c.form == "const{}" && (COMPARE.contains(&c.op) || c.op == "unary!") && err_has(got, "can only contain")
        },
    },
    Known {
        id: "B9/M2",
        why: "`const { }` unary `-`/`~` do not wrap",
        matches: |c, got| c.form == "const{}" && (c.op == "unary-" || c.op == "unary~") && err_has(got, "does not fit"),
    },
    Known {
        id: "R-2",
        why: "typed sub-word locals keep 32 bits",
        matches: |c, got| c.form == "typed-let" && wrong_value(got),
    },
    Known { id: "R-2 param", why: "sub-word params are not masked", matches: |c, got| c.form == "param" && wrong_value(got) },
    Known {
        id: "M1",
        why: "compound shift by a constant >= 32 is accepted",
        matches: |c, got| c.form == "compound-shift-range" && wrong_value(got),
    },
    Known {
        id: "B1",
        why: "address `==` folded wrongly at compile time",
        matches: |c, got| c.rel == "addr-eq" && c.form != "runtime" && wrong_value(got),
    },
    Known {
        id: "B2",
        why: "a const pointer cast loses its type",
        matches: |c, got| c.rel == "const-ptr" && ["const-decl", "const{}"].contains(&c.form) && wrong_value(got),
    },
    Known {
        id: "R-1",
        why: "`deref deref` of `ptr ptr u8` loads 32 bits",
        matches: |c, got| c.rel == "deref-deref" && wrong_value(got),
    },
];

/// `a op b` in every phase and position
fn phase_cases(r: &mut Rng, out: &mut Vec<Case>) {
    let op = r.pick(&BINARY);
    let a = r.val();
    let mut b = r.val();
    // run-time shifts by 32 or more are not defined (M3): keep them in range
    if op == "<<" || op == ">>" {
        b %= 32;
    }
    if (op == "/" || op == "%") && r.below(8) == 0 {
        b = 0;
    }
    let (sa, sb) = (r.lit(a), r.lit(b));
    let want = match eval(op, a, b) {
        Ok(v) => Want::Val(v),
        Err(e) => Want::Err(e),
    };
    let forms: Vec<(&'static str, String, String)> = vec![
        ("const-decl", format!("K const = {sa} {op} {sb}\n"), "  deref R = K".into()),
        ("const{}", String::new(), format!("  deref R = const {{ {sa} {op} {sb} }}")),
        ("inline", String::new(), format!("  deref R = {sa} {op} {sb}")),
        ("static-init", format!("S static u32 = {sa} {op} {sb}\n"), "  deref R = S".into()),
        ("let-let", String::new(), format!("  let x = {sa}\n  let y = {sb}\n  deref R = x {op} y")),
        ("let-id", String::new(), format!("  let x = id({sa})\n  let y = id({sb})\n  deref R = x {op} y")),
        ("run-imm", String::new(), format!("  let x = id({sa})\n  deref R = x {op} {sb}")),
        ("imm-run", String::new(), format!("  let y = id({sb})\n  deref R = {sa} {op} y")),
        ("statics", format!("X static u32 = {sa}\nY static u32 = {sb}\n"), format!("  deref R = X {op} Y")),
        ("nested", String::new(), format!("  let x = id({sa})\n  let y = id({sb})\n  deref R = (x + 0) {op} (y | 0)")),
        ("let-result", String::new(), format!("  let x = id({sa})\n  let y = id({sb})\n  let r = x {op} y\n  deref R = r")),
        (
            "if-cond",
            String::new(),
            format!("  let x = id({sa})\n  let y = id({sb})\n  let r = 0\n  if (x {op} y) != 0 {{\n    r = 1\n  }}\n  deref R = r"),
        ),
    ];
    for (form, decls, body) in forms {
        // a run-time `if` reduces the value to 0/1
        let want = match (&want, form) {
            (Want::Val(v), "if-cond") => Want::Val((*v != 0) as u32),
            _ => want.clone(),
        };
        out.push(Case { rel: "phase", form, op, ty: "", src: prog(&decls, &body), want });
    }
    if COMPOUND.contains(&op) {
        for (form, decls, body) in [
            ("compound", String::new(), format!("  let c = id({sa})\n  c {op}= id({sb})\n  deref R = c")),
            ("compound-imm", String::new(), format!("  let c = id({sa})\n  c {op}= {sb}\n  deref R = c")),
            ("compound-static", format!("X static u32 = {sa}\n"), format!("  X {op}= id({sb})\n  deref R = X")),
        ] {
            out.push(Case { rel: "phase", form, op, ty: "", src: prog(&decls, &body), want: want.clone() });
        }
    }

    // widths: stores truncate, loads zero-extend
    if let Want::Val(w) = want
        && !COMPARE.contains(&op)
    {
        for (ty, mask) in WIDTHS {
            let run = format!("  let x = id({sa})\n  let y = id({sb})\n");
            let cases: [(&'static str, String, String, Want); 6] = [
                ("as-run", String::new(), format!("{run}  deref R = (x {op} y) as {ty}"), Want::Val(w & mask)),
                ("as-const", String::new(), format!("  deref R = ({sa} {op} {sb}) as {ty}"), Want::Val(w & mask)),
                ("store-static", format!("Z static {ty}\n"), format!("{run}  Z = x {op} y\n  deref R = Z"), Want::Val(w & mask)),
                ("typed-let", String::new(), format!("{run}  let t: {ty} = x {op} y\n  deref R = t"), Want::Val(w & mask)),
                (
                    "ptr-store",
                    "Z static u32\n".into(),
                    format!("  Z = 0xFFFFFFFF\n{run}  let p = @Z as ptr {ty}\n  deref p = x {op} y\n  deref R = Z"),
                    Want::Val(!mask | (w & mask)),
                ),
                (
                    "static-init",
                    format!("S static {ty} = {sa} {op} {sb}\n"),
                    "  deref R = S".into(),
                    if w <= mask { Want::Val(w) } else { Want::Err("does not fit") },
                ),
            ];
            for (form, decls, body, want) in cases {
                out.push(Case { rel: "width", form, op, ty, src: prog(&decls, &body), want });
            }
            // sub-word operands are zero-extended, then the operation is 32-bit
            if let Ok(w2) = eval(op, a & mask, b & mask) {
                let decls = format!("X static {ty} = {}\nY static {ty} = {}\n", a & mask, b & mask);
                let src = prog(&decls, &format!("  deref R = X {op} Y"));
                out.push(Case { rel: "width", form: "subword-operands", op, ty, src, want: Want::Val(w2) });
            }
        }
        let (ty, mask) = r.pick(&WIDTHS);
        let decls = format!("f fn(v: {ty}) u32 {{\n  return v\n}}\n");
        let src = prog(&decls, &format!("  deref R = f(id({sa}) {op} id({sb}))"));
        out.push(Case { rel: "width", form: "param", op, ty, src, want: Want::Val(w & mask) });
    }

    // unary operators
    let u = r.pick(&["-", "~", "!"]);
    let uw = match u {
        "-" => a.wrapping_neg(),
        "~" => !a,
        _ => (a == 0) as u32,
    };
    let op = match u {
        "-" => "unary-",
        "~" => "unary~",
        _ => "unary!",
    };
    for (form, decls, body) in [
        ("const-decl", format!("K const = {u}{sa}\n"), "  deref R = K".to_string()),
        ("const{}", String::new(), format!("  deref R = const {{ {u}{sa} }}")),
        ("inline", String::new(), format!("  deref R = {u}{sa}")),
        ("static-init", format!("S static u32 = {u}{sa}\n"), "  deref R = S".into()),
        ("let-id", String::new(), format!("  let x = id({sa})\n  deref R = {u}x")),
    ] {
        out.push(Case { rel: "phase", form, op, ty: "", src: prog(&decls, &body), want: Want::Val(uw) });
    }

    // shift amounts out of range are an error wherever they are constant
    let (sop, amount) = (r.pick(&["<<", ">>"]), 32 + r.below(70));
    for (form, decls, body) in [
        ("const-decl", format!("K const = {sa} {sop} {amount}\n"), "  deref R = K".to_string()),
        ("run-imm", String::new(), format!("  let x = id({sa})\n  deref R = x {sop} {amount}")),
        ("compound-shift-range", String::new(), format!("  let c = id({sa})\n  c {sop}= {amount}\n  deref R = c")),
    ] {
        out.push(Case { rel: "shift-range", form, op: sop, ty: "", src: prog(&decls, &body), want: Want::Err("shift") });
    }
}

/// pointers: `p[k]` is `deref (p + k)`, scaled by the element size
fn pointer_cases(r: &mut Rng, out: &mut Vec<Case>) {
    for (ty, size) in [("u8", 1u32), ("u16", 2), ("u32", 4)] {
        let mask = if size == 4 { u32::MAX } else { (1 << (size * 8)) - 1 };
        let k = r.below(8);
        let v = r.val();
        let decls = format!("A static [8 {ty}]\n");
        let fill = format!("  let k = id({k})\n  A[k] = id({v})\n  let p = &A[0]\n");
        for (form, read) in [("index", "p[k]"), ("deref-add", "deref (p + k)"), ("static-index", "A[k]")] {
            let src = prog(&decls, &format!("{fill}  deref R = {read}"));
            out.push(Case { rel: "ptr", form, op: "", ty, src, want: Want::Val(v & mask) });
        }
        // the address of an element
        let src = prog(&decls, &format!("  let p = &A[0]\n  let q = p + id({k})\n  deref R = (q as u32) - (@A as u32)"));
        out.push(Case { rel: "ptr", form: "scaled-add", op: "", ty, src, want: Want::Val(k * size) });

        // a constant pointer cast keeps its type in every phase (B2)
        let base = 0x1000;
        for (form, decls, body) in [
            ("const-decl", format!("K const = {base:#x} as ptr {ty}\n"), format!("  deref R = (K + {k}) as u32")),
            ("const{}", String::new(), format!("  deref R = const {{ ({base:#x} as ptr {ty}) + {k} }}")),
            ("inline", String::new(), format!("  deref R = (({base:#x} as ptr {ty}) + {k}) as u32")),
            ("runtime", String::new(), format!("  let p = id({base:#x}) as ptr {ty}\n  deref R = (p + id({k})) as u32")),
        ] {
            out.push(Case { rel: "const-ptr", form, op: "+", ty, src: prog(&decls, &body), want: Want::Val(base + k * size) });
        }
    }

    // `@A + 4 == @B` when B follows A (B1)
    let decls = "A static u32\nB static u32\n";
    for (form, decls, body) in [
        ("const-decl", format!("{decls}K const = @A + 4 == @B\n"), "  deref R = K".to_string()),
        ("const-if", decls.to_string(), "  let r = 0\n  const if @A + 4 == @B {\n    r = 1\n  }\n  deref R = r".into()),
        ("runtime", decls.to_string(), "  let a = @A\n  deref R = a + 4 == @B".into()),
    ] {
        out.push(Case { rel: "addr-eq", form, op: "==", ty: "", src: prog(&decls, &body), want: Want::Val(1) });
    }

    // `deref deref` reads the pointee's width (R-1); a high byte tells the
    // widths apart
    let v = r.val() | 0xAB00;
    let decls = "C static u32\nP static ptr u8\nPP static ptr ptr u8\n";
    let body = format!("  C = id({v})\n  P = @C as ptr u8\n  PP = @P as ptr ptr u8\n  deref R = deref deref PP");
    out.push(Case { rel: "deref-deref", form: "static", op: "", ty: "u8", src: prog(decls, &body), want: Want::Val(v & 0xFF) });
}

/// principle 1: a statement that needs a frame is an error in a nude or thin
/// fn, and fine in a plain one; checked by compiling only
fn frame_cases(out: &mut Vec<(String, String, bool)>) {
    let decls = "P struct {\n  a: u32,\n  b: u32,\n}\nG static u32\nH static u32\nQ static P\n\
                 mk fn() P {\n  return {:P .a = 1, .b = 2}\n}\ntake fn(p: P) {\n  G = p.a\n}\nf1 fn(x: u32) {\n}\n";
    let stmts: [(&str, &str, bool); 8] = [
        ("let", "  let v = G + 1\n  G = v", true),
        ("runtime-for", "  for i : 0 < G {\n    G += 1\n  }", true),
        ("struct-result-call", "  Q = mk()", true),
        ("struct-copy-arg", "  take(Q)", true),
        ("struct-literal-arg", "  take({:P .a = 1, .b = 2})", true),
        ("spill", "  G = (G + 1) - (H + 2)", false),
        ("scalar-call", "  f1(G + 1)", false),
        ("statics", "  G = H\n  Q = {:P .a = G, .b = 2}", false),
    ];
    for kind in ["", " \"thin\"", " \"nude\""] {
        for (name, stmt, needs_frame) in stmts {
            let src = format!("{decls}h fn{kind} {{\n{stmt}\n}}\n_entry fn {{\n}}\n");
            out.push((format!("kind={kind:?} {name}"), src, needs_frame && !kind.is_empty()));
        }
        if !kind.is_empty() {
            let src = format!("{decls}h fn(a: u32){kind} {{\n}}\n_entry fn {{\n}}\n");
            out.push((format!("kind={kind:?} params"), src, true));
        }
    }
}

fn agrees(got: &Out, want: &Want) -> bool {
    match (got, want) {
        (Out::Val(g), Want::Val(w)) => g == w,
        (Out::Err(e), Want::Err(w)) => e.contains(w),
        _ => false,
    }
}

#[test]
fn semantics_mutations() {
    let seeds: Vec<u64> = match std::env::var("OAK_SEED") {
        Ok(s) => vec![s.parse().expect("OAK_SEED")],
        Err(_) => vec![1, 2, 3],
    };
    let rounds: u32 = std::env::var("OAK_CASES").map(|s| s.parse().expect("OAK_CASES")).unwrap_or(25);

    let mut hits: BTreeMap<&str, u32> = KNOWN.iter().map(|k| (k.id, 0)).collect();
    let mut failures = String::new();
    let mut runs = 0;
    for &seed in &seeds {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0x2545_F491_4F6C_DD1D));
        let mut cases = Vec::new();
        for _ in 0..rounds {
            phase_cases(&mut r, &mut cases);
        }
        pointer_cases(&mut r, &mut cases);

        // per round of `phase` cases: every phase that gives a value gives the same one
        for c in cases {
            let got = run(&c.src);
            runs += 1;
            if agrees(&got, &c.want) {
                continue;
            }
            if let Some(k) = KNOWN.iter().find(|k| (k.matches)(&c, &got)) {
                *hits.get_mut(k.id).unwrap() += 1;
                continue;
            }
            if failures.len() < 20_000 {
                let _ = writeln!(
                    failures,
                    "seed {seed} [{} {} {} {}] got {got:?}, want {:?}\n{}",
                    c.rel, c.form, c.op, c.ty, c.want, c.src
                );
            }
        }
    }

    let mut frames = Vec::new();
    frame_cases(&mut frames);
    for (name, src, want_err) in frames {
        let o = oakc::compile(Source::new("t.oak", &src));
        let err = o.diagnostics.iter().find(|d| !d.is_warning()).and_then(|d| d.get_title());
        if err.is_some() != want_err {
            let _ = writeln!(failures, "[frame {name}] error {err:?}, want an error: {want_err}\n{src}");
        }
    }

    for k in KNOWN {
        if hits[k.id] == 0 {
            let _ = writeln!(failures, "known bug {} ({}) no longer fails: remove it from KNOWN", k.id, k.why);
        }
    }
    eprintln!("{runs} programs run; known bugs hit: {hits:?}");
    assert!(failures.is_empty(), "{failures}");
}
