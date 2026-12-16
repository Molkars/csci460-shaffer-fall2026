use chisel::Source;

use super::*;

fn parse(src: &str) -> Parsed {
    parse_file(Source::new("test.oak", src))
}

fn clean(src: &str) -> File {
    let p = parse(src);
    assert!(
        p.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        p.diagnostics
            .iter()
            .map(|d| d.render())
            .collect::<Vec<_>>()
            .join("\n")
    );
    p.file
}

fn titles(p: &Parsed) -> Vec<String> {
    p.diagnostics
        .iter()
        .map(|d| d.get_title().unwrap_or("").to_string())
        .collect()
}

#[test]
fn example_files() {
    // the kernel parses cleanly; find declarations by name, so reordering the
    // file or adding to it doesn't matter
    let f = clean(include_str!("../../../os/os.oak"));
    let decl = |name: &str| f.decls.iter().find(|d| d.name.name == name).unwrap();
    for name in ["PAGE_SIZE", "PAGE_ENTRIES", "USER_BASE", "SYS_EXIT"] {
        assert!(matches!(decl(name).kind, DeclKind::Const(_)), "{name}");
    }
    assert!(matches!(&decl("MEMSIZE").kind, DeclKind::Static(s) if s.init.is_none()));
    let DeclKind::Union(u) = &decl("MemPageEntry").kind else {
        panic!()
    };
    assert_eq!(u.subtype.name.name, "u32");
    assert_eq!(u.fields.as_ref().unwrap().len(), 5);
    assert!(matches!(&decl("ProcessControlBlock").kind, DeclKind::Struct(_)));
    let DeclKind::Fn(entry) = &decl("_entry").kind else {
        panic!()
    };
    assert!(entry.nude.is_some());
    for name in ["create_proc", "schedule", "alloc_frame", "syscall_handler"] {
        assert!(matches!(decl(name).kind, DeclKind::Fn(_)), "{name}");
    }
    // the other os files parse too
    for src in [
        include_str!("../../../os/core.oak"),
        include_str!("../../../os/boot.oak"),
        include_str!("../../../os/user.oak"),
        include_str!("../../../os/shell.oak"),
        include_str!("../../../os/gol.oak"),
    ] {
        clean(src);
    }
}

#[test]
fn inline_asm_and_register_assignment() {
    let f = clean("f fn {\n  asm {\n    $sp = $fp\n    $fp = N + 1\n    nop\n  }\n}\n");
    let DeclKind::Fn(func) = &f.decls[0].kind else {
        panic!()
    };
    let Stmt::Asm(b) = &func.body.stmts[0] else {
        panic!()
    };
    assert_eq!(b.stmts.len(), 3);
    assert!(matches!(
        &b.stmts[0],
        AsmStmt::Assign {
            dst: Expr::Register { .. },
            ..
        }
    ));
    assert!(matches!(
        &b.stmts[1],
        AsmStmt::Assign {
            value: Expr::Binary { .. },
            ..
        }
    ));
}

#[test]
fn assignment_needs_a_value() {
    let p = parse("f fn {\n  asm {\n    $sp =\n    nop\n  }\n}\n");
    assert_eq!(p.diagnostics.len(), 1);
    // recovered: the nop after it is still parsed
    let DeclKind::Fn(func) = &p.file.decls[0].kind else {
        panic!()
    };
    let Stmt::Asm(b) = &func.body.stmts[0] else {
        panic!()
    };
    assert_eq!(b.stmts.len(), 1);
}

#[test]
fn empty_file() {
    assert!(clean("").decls.is_empty());
    assert!(clean("\n\n// just a comment\n").decls.is_empty());
}

#[test]
fn cast_precedence() {
    let value = |src: &str| match clean(&format!("N const = {src}\n")).decls.remove(0).kind {
        DeclKind::Const(c) => c.value,
        _ => panic!(),
    };
    // binds tighter than a binary operator: `a << (12 as ptr T)`
    let Expr::Binary { op: BinOp::Shl, rhs, .. } = value("a << 12 as ptr T") else {
        panic!()
    };
    let Expr::Cast { ty, .. } = *rhs else { panic!() };
    assert_eq!(ty.name.name, "ptr");
    assert_eq!(ty.pointee.unwrap().name.name, "T");
    // looser than postfix: `(a[1]) as u8`, `(a.b) as u32`
    let Expr::Cast { expr, ty, .. } = value("a[1] as u8") else { panic!() };
    assert!(matches!(*expr, Expr::Index { .. }));
    assert_eq!(ty.name.name, "u8");
    let Expr::Cast { expr, .. } = value("a.b as u32") else { panic!() };
    assert!(matches!(*expr, Expr::Field { .. }));
    // looser than a prefix operator, left-associative, and parens group
    let Expr::Cast { expr, ty, .. } = value("-a as u32 as u8") else { panic!() };
    assert_eq!(ty.name.name, "u8");
    let Expr::Cast { expr, .. } = *expr else { panic!() };
    assert!(matches!(*expr, Expr::Unary { op: UnOp::Neg, .. }));
    let Expr::Cast { expr, .. } = value("(a + 1) as ptr opaque") else { panic!() };
    assert!(matches!(*expr, Expr::Binary { op: BinOp::Add, .. }));
}

#[test]
fn cast_needs_a_type() {
    let p = parse("N const = 1 as\n");
    assert!(!p.diagnostics.is_empty());
}

#[test]
fn typed_const() {
    let f = clean("N const int = 1 + 2 * 3\n");
    let DeclKind::Const(c) = &f.decls[0].kind else {
        panic!()
    };
    assert_eq!(c.ty.as_ref().unwrap().name.name, "int");
    // precedence: 1 + (2 * 3)
    let Expr::Binary {
        op: BinOp::Add,
        rhs,
        ..
    } = &c.value
    else {
        panic!("{:?}", c.value)
    };
    assert!(matches!(**rhs, Expr::Binary { op: BinOp::Mul, .. }));
}

#[test]
fn asm_with_type_dispatch() {
    let f = clean(
        r#"
print asm(v: any) {
    const if v: int { mov $d0, v; syscall } else if v: str {
        mov $d0, 1
        mov $d1, v.$len
        syscall
    } else { report v "invalid argument, expected str or int" }
}
"#,
    );
    let DeclKind::Asm(a) = &f.decls[0].kind else {
        panic!()
    };
    assert_eq!(a.params.len(), 1);
    let AsmStmt::If(i) = &a.body.stmts[0] else {
        panic!()
    };
    assert!(matches!(i.cond, Expr::TypeTest { .. }));
    assert_eq!(i.then.stmts.len(), 2);
    let Some(Else::If(second)) = &i.otherwise else {
        panic!()
    };
    assert_eq!(second.then.stmts.len(), 3);
    let Some(Else::Block(last)) = &second.otherwise else {
        panic!()
    };
    assert!(matches!(&last.stmts[0], AsmStmt::Report { args, .. } if args.len() == 2));
}

#[test]
fn asm_operands() {
    let f = clean("x asm {\n  load32 $d0, [$pc]\n  mov $, 0x10\n}\n");
    let DeclKind::Asm(a) = &f.decls[0].kind else {
        panic!()
    };
    let AsmStmt::Insn { operands, .. } = &a.body.stmts[0] else {
        panic!()
    };
    assert!(matches!(&operands[1], Expr::Mem { .. }));
    let AsmStmt::Insn { operands, .. } = &a.body.stmts[1] else {
        panic!()
    };
    assert!(matches!(&operands[0], Expr::Register { name, .. } if name.is_empty()));
    assert!(matches!(&operands[1], Expr::Int { value: 16, .. }));
}

#[test]
fn newlines_ignored_in_parens() {
    clean("f fn {\n  g(1,\n    2,\n  )\n}\n");
}

#[test]
fn two_statements_one_line_is_an_error() {
    let p = parse("f fn {\n  a() b()\n  c()\n}\n");
    assert_eq!(p.diagnostics.len(), 1);
    // the rest of the file still parsed
    let DeclKind::Fn(f) = &p.file.decls[0].kind else {
        panic!()
    };
    // the malformed line is dropped
    assert_eq!(f.body.stmts.len(), 1);
}

#[test]
fn recovers_between_statements() {
    let p = parse("f fn {\n  a(\n  b()\n  )) \n  c()\n}\nn const = 1\n");
    assert!(!p.diagnostics.is_empty());
    assert_eq!(p.file.decls.len(), 2, "{:?}", titles(&p));
}

#[test]
fn recovers_between_decls() {
    let p = parse("fn foo {}\nbad ??? \nok const = 1\nalso fn { x() }\n");
    // `fn` as a name, then `?` characters
    assert!(p.diagnostics.len() >= 2);
    let names: Vec<_> = p.file.decls.iter().map(|d| d.name.name.as_str()).collect();
    assert_eq!(names, ["ok", "also"]);
}

#[test]
fn bad_header_skips_whole_block() {
    let p = parse("a fnn {\n  x()\n}\nb const = 2\n");
    assert_eq!(p.file.decls.len(), 1);
    assert_eq!(p.file.decls[0].name.name, "b");
}

#[test]
fn unclosed_brace_reported_once() {
    let p = parse("f fn {\n  a()\n");
    assert_eq!(titles(&p), ["unclosed `{`"]);
    assert_eq!(p.file.decls.len(), 1);
}

#[test]
fn stray_close_brace() {
    let p = parse("}\nx const = 1\n");
    assert_eq!(titles(&p), ["unmatched `}`"]);
    assert_eq!(p.file.decls.len(), 1);
}

#[test]
fn else_on_new_line() {
    let p = parse("f fn {\n  if a {\n  }\n  else {\n  }\n}\n");
    assert_eq!(p.diagnostics.len(), 1);
}

#[test]
fn lexer_errors_do_not_stop_parsing() {
    let p = parse("a const = \"oops\nb const = 99999999999999999999\nc const = 3\n");
    // unterminated string, overflow; all three decls survive
    assert_eq!(titles(&p).len(), 2, "{:?}", titles(&p));
    assert_eq!(p.file.decls.len(), 3);
}

#[test]
fn unknown_fn_attribute() {
    let p = parse("f fn \"naked\" {}\n");
    assert_eq!(p.diagnostics.len(), 1);
    assert_eq!(p.file.decls.len(), 1);
}

#[test]
fn no_infinite_loop_on_garbage() {
    for src in [
        "{{{{",
        "}}}}",
        "))))",
        "a fn {{{",
        "a asm { if",
        "a const",
        "$",
        "\"",
        "/*",
    ] {
        let p = parse(src);
        assert!(!p.diagnostics.is_empty(), "{src:?}");
    }
}

#[test]
fn macro_invocations() {
    let f = clean("m asm { a! $d0, 1\n b!(2)\n c! }\nf fn {\n  m!\n  m!()\n  m!(1, 2)\n}\n");
    let DeclKind::Asm(a) = &f.decls[0].kind else {
        panic!()
    };
    let args: Vec<_> = a
        .body
        .stmts
        .iter()
        .map(|s| match s {
            AsmStmt::Macro(m) => m.args.len(),
            s => panic!("{s:?}"),
        })
        .collect();
    assert_eq!(args, [2, 1, 0]);
    let DeclKind::Fn(func) = &f.decls[1].kind else {
        panic!()
    };
    assert!(func.body.stmts.iter().all(|s| matches!(s, Stmt::Macro(_))));
}

#[test]
fn statics_and_address_of() {
    let f = clean(
        "A static u32\nB static u8 = 1 + 2\nf fn {\n  asm {\n    mov $d0, @A\n    $d1 = @B\n  }\n}\n",
    );
    let DeclKind::Static(a) = &f.decls[0].kind else {
        panic!()
    };
    assert_eq!(a.ty.name.name, "u32");
    assert!(a.init.is_none());
    assert!(matches!(&f.decls[1].kind, DeclKind::Static(s) if s.init.is_some()));
    let DeclKind::Fn(func) = &f.decls[2].kind else {
        panic!()
    };
    let Stmt::Asm(b) = &func.body.stmts[0] else {
        panic!()
    };
    let AsmStmt::Insn { operands, .. } = &b.stmts[0] else {
        panic!()
    };
    assert!(matches!(&operands[1], Expr::AddrOf { name, .. } if name.name == "A"));
    assert!(matches!(
        &b.stmts[1],
        AsmStmt::Assign {
            value: Expr::AddrOf { .. },
            ..
        }
    ));
}

#[test]
fn address_of_needs_a_name() {
    let p = parse("f fn {\n  asm {\n    mov $d0, @\n    nop\n  }\n}\n");
    assert_eq!(p.diagnostics.len(), 1);
}

#[test]
fn union_declarations() {
    let f = clean(
        "Entry union(u32) {\n  base: 20\n  padding: _\n  user: 1\n  perms: 2\n  present: 1\n}\nHandle union(u16)\nWrapped union(Entry) { all: _ }\n",
    );
    let DeclKind::Union(u) = &f.decls[0].kind else {
        panic!()
    };
    assert_eq!(u.subtype.name.name, "u32");
    let fields = u.fields.as_ref().unwrap();
    let names: Vec<_> = fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(names, ["base", "padding", "user", "perms", "present"]);
    assert!(matches!(
        fields[0].width,
        FieldWidth::Bits(Expr::Int { value: 20, .. })
    ));
    assert!(matches!(fields[1].width, FieldWidth::Fill(_)));

    // the block is optional
    let DeclKind::Union(h) = &f.decls[1].kind else {
        panic!()
    };
    assert!(h.fields.is_none());
    assert_eq!(h.subtype.name.name, "u16");

    // fields on one line, separated by `;`
    let f = clean("E union(u8) { a: 3; b: _ }\n");
    let DeclKind::Union(e) = &f.decls[0].kind else {
        panic!()
    };
    assert_eq!(e.fields.as_ref().unwrap().len(), 2);
}

#[test]
fn union_syntax_errors() {
    // `struct(n)` takes a size, not a subtype; here the size is missing
    let p = parse("E struct() {\n  a: 1\n}\nok const = 1\n");
    assert_eq!(p.diagnostics.len(), 1);
    // the broken struct stays, marked errored, and parsing goes on after it
    assert_eq!(p.file.decls.len(), 2, "recovers after the bad block");
    assert!(p.file.decls[0].errored && !p.file.decls[1].errored);

    // a bad field is reported, the others survive
    let p = parse("E union(u32) {\n  a 3\n  b: _\n}\n");
    assert_eq!(p.diagnostics.len(), 1);
    let DeclKind::Union(u) = &p.file.decls[0].kind else {
        panic!()
    };
    assert_eq!(u.fields.as_ref().unwrap().len(), 1);

    let p = parse("E union u32\n");
    assert_eq!(p.diagnostics.len(), 1);
}

#[test]
fn struct_syntax() {
    // commas, newlines and arrays; a trailing comma is fine
    let f = clean("P struct {\n  a: u32,\n  b: u8, c: u16\n  d: [4 u8],\n}\n");
    let DeclKind::Struct(s) = &f.decls[0].kind else {
        panic!()
    };
    let names: Vec<_> = s.fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(names, ["a", "b", "c", "d"]);
    assert!(s.fields[3].ty.is_array());

    // a bad field is reported, the others survive
    let p = parse("P struct {\n  a u32\n  b: u8\n}\n");
    assert_eq!(p.diagnostics.len(), 1);
    let DeclKind::Struct(s) = &p.file.decls[0].kind else {
        panic!()
    };
    assert_eq!(s.fields.len(), 1);
}

#[test]
fn parsing_continues_after_an_error_in_one_declaration() {
    let p = parse(
        "a fn {\n    call x\n    foo\n}\nB const = 1 2\nC const = 3\nD struct {\n x: u32 y\n}\nE const\nF const = 4\n",
    );
    let names: Vec<_> = p
        .file
        .decls
        .iter()
        .map(|d| (d.name.name.as_str(), d.errored))
        .collect();
    // `a` keeps its good statement and is not errored; B and D keep their
    // names as errored declarations; `E` fails at the `=`; C and F are fine
    assert_eq!(
        names,
        [("a", false), ("B", true), ("C", false), ("D", true), ("E", true), ("F", false)]
    );
    let DeclKind::Fn(a) = &p.file.decls[0].kind else {
        panic!()
    };
    assert_eq!(a.body.stmts.len(), 1);
    assert_eq!(titles(&p).len(), 4, "{:?}", titles(&p));
}

#[test]
fn declaration_without_a_kind_is_dropped() {
    let p = parse("a\nB const = 1\n");
    assert_eq!(p.file.decls.len(), 1);
    assert!(!titles(&p).is_empty());
}

#[test]
fn reference_expression() {
    let f = clean("A static [2 S]\nP static ptr u32\nf fn {\n  P = &A[1].x\n}\n");
    let DeclKind::Fn(func) = &f.decls[2].kind else {
        panic!()
    };
    let Stmt::Assign { value, .. } = &func.body.stmts[0] else {
        panic!()
    };
    let Expr::Ref { place, .. } = value else {
        panic!()
    };
    assert!(matches!(&**place, Expr::Field { base, .. } if matches!(&**base, Expr::Index { .. })));
    // still a binary and
    clean("C const = 6 & 3\n");
}

#[test]
fn loop_for_and_break() {
    let f = clean("f fn {\n  loop {\n    for i < 4 { T[i] = h }\n    break\n  }\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    let Stmt::Loop { body, .. } = &f.body.stmts[0] else {
        panic!()
    };
    assert!(matches!(&body.stmts[0], Stmt::ForRange { var, konst: false, .. } if var.name == "i"));
    assert!(matches!(body.stmts[1], Stmt::Break(_)));
}

#[test]
fn reserved_words_are_not_names() {
    for kw in [
        "loop", "for", "while", "break", "continue", "return", "let", "match", "deref", "if",
        "else", "const", "as",
    ] {
        for src in [
            format!("f fn {{\n  {kw} = 1\n}}\n"),
            format!("f fn {{\n  let {kw} = 1\n}}\n"),
            format!("f fn {{\n  x = {kw}\n}}\n"),
            format!("f fn({kw}: u32) {{\n}}\n"),
            format!("{kw} fn {{\n}}\n"),
        ] {
            let p = parse(&src);
            assert!(!p.diagnostics.is_empty(), "{src:?} parsed cleanly");
        }
    }
    let p = parse("f fn {\n  let loop = 1\n}\n");
    assert!(titles(&p)[0].contains("keyword"), "{:?}", titles(&p));
    // `$reg` tokens and macro names are unaffected
    clean("f fn {\n  asm { mov $d0, $pc }\n  m!\n}\n");
}

#[test]
fn bad_for_and_loop_headers_recover() {
    let p = parse("f fn {\n  for < 3 { nop }\n  for i 3 { nop }\n  loop\n  x = 1\n}\ng const = 1\n");
    assert!(titles(&p).len() >= 3, "{:?}", titles(&p));
    assert!(p.file.decls.iter().any(|d| d.name.name == "g"));
}

#[test]
fn match_with_asm_scrutinee() {
    let f = clean(
        "f fn {\n  match (asm { ctlr $cr }) {\n    0 => a()\n    1 + 1 => { b!\n c!() }\n    _ => b!\n  }\n}\n",
    );
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    let Stmt::Match {
        scrutinee, arms, ..
    } = &f.body.stmts[0]
    else {
        panic!()
    };
    assert!(matches!(scrutinee, Expr::Asm { block, .. } if block.stmts.len() == 1));
    assert_eq!(arms.len(), 3);
    assert!(matches!(arms[0].pattern, MatchPattern::Value(Expr::Int { .. })));
    assert!(matches!(arms[1].pattern, MatchPattern::Value(Expr::Binary { .. })));
    assert_eq!(arms[1].body.stmts.len(), 2);
    assert!(matches!(arms[2].pattern, MatchPattern::Default(_)));
}

#[test]
fn match_scrutinee_is_any_expression() {
    let f = clean(
        "f fn {\n  match x + 1 {\n    0 => a()\n    1..4 => b()\n    4..=9 => c()\n    _ => d()\n  }\n  match (asm { ctlr $cr }) {\n    _ => a()\n  }\n  match deref p {\n    _ => a()\n  }\n}\n",
    );
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    let Stmt::Match { scrutinee, arms, .. } = &f.body.stmts[0] else {
        panic!()
    };
    assert!(matches!(scrutinee, Expr::Binary { .. }));
    assert!(matches!(arms[1].pattern, MatchPattern::Range { inclusive: false, .. }));
    assert!(matches!(arms[2].pattern, MatchPattern::Range { inclusive: true, .. }));
}

#[test]
fn deref_is_a_prefix_operator() {
    let f = clean("f fn {\n  let a = deref (p as ptr u32)\n  let b = deref deref p\n  deref (p) = 1\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    let Stmt::Let { value, .. } = &f.body.stmts[1] else {
        panic!()
    };
    let Expr::Unary { op: UnOp::Deref, operand, .. } = value else {
        panic!()
    };
    assert!(matches!(&**operand, Expr::Unary { op: UnOp::Deref, .. }));
    assert!(matches!(&f.body.stmts[2], Stmt::Assign { target: Expr::Unary { op: UnOp::Deref, .. }, .. }));
    let p = parse("f fn {\n  let a = *p\n}\n");
    assert!(titles(&p)[0].contains("prefix"), "{:?}", titles(&p));
}

#[test]
fn newline_after_a_binary_operator_continues() {
    let f = clean("A const = 1 +\n  2\nf fn {\n  let x = a ||\n    b &&\n    c\n  y = 3\n}\n");
    let DeclKind::Fn(f) = &f.decls[1].kind else {
        panic!()
    };
    assert_eq!(f.body.stmts.len(), 2);
    // a newline before the operator still ends the statement
    assert!(!parse("f fn {\n  let x = a\n    + b\n}\n").diagnostics.is_empty());
}

#[test]
fn union_fields_may_be_comma_separated() {
    let f = clean("U union(u32) {\n  a: 4, b: 4\n  c: 8,\n  d: _\n}\nV union(u32) { a: 4, b: _ }\n");
    let DeclKind::Union(u) = &f.decls[0].kind else {
        panic!()
    };
    assert_eq!(u.fields.as_ref().unwrap().len(), 4);
}

#[test]
fn bad_match_recovers() {
    // no value
    let p = parse("f fn {\n  match {\n    0 => a()\n  }\n  x = 1\n}\ng const = 1\n");
    assert!(!titles(&p).is_empty());
    assert!(p.file.decls.iter().any(|d| d.name.name == "g"));
    // a malformed arm is dropped, the others survive
    let p = parse("f fn {\n  match (asm { nop }) {\n    0 a()\n    1 => b()\n    _ => c()\n  }\n}\ng const = 1\n");
    assert_eq!(titles(&p).len(), 1, "{:?}", titles(&p));
    let DeclKind::Fn(f) = &p.file.decls[0].kind else {
        panic!()
    };
    let Stmt::Match { arms, .. } = &f.body.stmts[0] else {
        panic!()
    };
    assert_eq!(arms.len(), 2);
    assert!(p.file.decls.iter().any(|d| d.name.name == "g"));
}

#[test]
fn fn_signature() {
    let f = clean(
        "a fn(x: u32, y: ptr u8) u32 \"thin\" {\n}\nb fn(z) {\n}\nc fn [4 u8] {\n}\nd fn() {\n}\ne fn {\n}\nf fn \"nude\" {\n}\n",
    );
    let func = |i: usize| match &f.decls[i].kind {
        DeclKind::Fn(func) => func,
        _ => panic!(),
    };
    let a = func(0);
    assert_eq!(a.params.len(), 2);
    assert_eq!(a.params[1].ty.as_ref().unwrap().name.name, "ptr");
    assert_eq!(a.ret.as_ref().unwrap().name.name, "u32");
    assert!(a.thin.is_some());
    assert!(func(1).params[0].ty.is_none());
    assert!(func(2).ret.as_ref().unwrap().len.is_some());
    assert!(func(3).params.is_empty() && func(3).ret.is_none());
    assert!(func(4).params.is_empty() && func(4).ret.is_none());
    assert!(func(5).nude.is_some());
}

#[test]
fn fn_signature_errors() {
    assert!(!parse("a fn(x: ) {\n}\n").diagnostics.is_empty());
}

#[test]
fn deref_expression() {
    let f = clean("P static ptr u32\nf fn {\n  let x = deref P\n  deref P = deref P\n}\n");
    let DeclKind::Fn(func) = &f.decls[1].kind else {
        panic!()
    };
    let Stmt::Let { value, .. } = &func.body.stmts[0] else {
        panic!()
    };
    assert!(matches!(value, Expr::Unary { op: UnOp::Deref, .. }));
    let Stmt::Assign { target, .. } = &func.body.stmts[1] else {
        panic!()
    };
    assert!(matches!(target, Expr::Unary { op: UnOp::Deref, .. }));
}

#[test]
fn return_with_and_without_value() {
    let f = clean("f fn() u32 {\n  return 1\n  return\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    assert!(matches!(&f.body.stmts[0], Stmt::Return { value: Some(_), .. }));
    assert!(matches!(&f.body.stmts[1], Stmt::Return { value: None, .. }));
}

#[test]
fn runtime_for_parses_next_to_the_compile_time_for() {
    let f = clean("f fn {\n  for i < 4 { }\n  for j : a < b + 1 { }\n  for k : 0 <= n { }\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    assert!(matches!(&f.body.stmts[0], Stmt::ForRange { var, start: Expr::Int { value: 0, .. }, konst: false, .. } if var.name == "i"));
    let Stmt::ForRange { var, start, cond, .. } = &f.body.stmts[1] else {
        panic!()
    };
    assert_eq!(var.name, "j");
    assert!(matches!(start, Expr::Name(n) if n.name == "a"));
    let Expr::Binary { op, lhs, rhs, .. } = cond else {
        panic!()
    };
    assert!(matches!(op, BinOp::Lt));
    assert!(matches!(&**lhs, Expr::Name(n) if n.name == "j"));
    assert!(matches!(&**rhs, Expr::Binary { op: BinOp::Add, .. }));
    let Stmt::ForRange { cond, .. } = &f.body.stmts[2] else {
        panic!()
    };
    assert!(matches!(cond, Expr::Binary { op: BinOp::Le, .. }));
}

#[test]
fn const_for_parses() {
    let f = clean("f fn {\n  const for i < 4 { }\n  const for j : 1 <= 3 { }\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    assert!(matches!(&f.body.stmts[0], Stmt::ForRange { konst: true, .. }));
    assert!(matches!(&f.body.stmts[1], Stmt::ForRange { konst: true, .. }));
}

#[test]
fn runtime_for_bad_operator_is_an_error() {
    for op in ["==", ">", ">=", "!="] {
        let p = parse(&format!("f fn {{\n  for i : 0 {op} 4 {{ }}\n}}\n"));
        assert!(!p.diagnostics.is_empty(), "{op}");
        assert!(titles(&p)[0].contains("`<` or `<=`"), "{:?}", titles(&p));
    }
}

#[test]
fn const_blocks() {
    let f = clean(
        "T const = const { 1 << 2 }\nf fn {\n  let a = const { @T >> 12 }\n  g(const {\n    1 + 2\n  })\n  asm { mov $d0, const { X! - 4 } }\n}\nS static [const { 2 } u8]\n",
    );
    let DeclKind::Const(c) = &f.decls[0].kind else {
        panic!()
    };
    assert!(matches!(c.value, Expr::ConstBlock { .. }));
    let DeclKind::Fn(func) = &f.decls[1].kind else {
        panic!()
    };
    assert_eq!(func.body.stmts.len(), 3);
}

#[test]
fn const_block_does_not_disturb_const_if() {
    let f = clean("f fn {\n  const if 1 { nop }\n  let c = const { 1 }\n}\n");
    let DeclKind::Fn(func) = &f.decls[0].kind else {
        panic!()
    };
    assert!(matches!(func.body.stmts[0], Stmt::ConstIf(_)));
}

#[test]
fn bad_const_blocks() {
    let p = parse("f fn {\n  let a = const { }\n}\ng const = 1\n");
    assert_eq!(titles(&p), ["`const { }` needs an expression"]);
    assert!(p.file.decls.iter().any(|d| d.name.name == "g"));
    let p = parse("f fn {\n  let a = const { 1; 2 }\n}\n");
    assert!(titles(&p)[0].starts_with("expected `}`"), "{:?}", titles(&p));
    let p = parse("f fn {\n  let a = const { 1\n 2 }\n}\n");
    assert!(titles(&p)[0].starts_with("expected `}`"), "{:?}", titles(&p));
    let p = parse("f fn {\n  let a = const 1\n}\n");
    assert!(!titles(&p).is_empty());
}

#[test]
fn dollar_property_after_a_dot() {
    let f = clean("S const = Context.flags.$offset\nf asm { add $s, Context.$size - 4\n mov $d0, @b + b.$size }\n");
    let DeclKind::Const(c) = &f.decls[0].kind else {
        panic!()
    };
    // `.flags` stays a plain field, `.$offset` keeps its `$`
    let Expr::Field { base, name, .. } = &c.value else {
        panic!("{:?}", c.value)
    };
    assert_eq!(name.name, "$offset");
    assert!(matches!(&**base, Expr::Field { name, .. } if name.name == "flags"));
    // in an asm body `$size` after a dot is a property, `$s` elsewhere a register
    let DeclKind::Asm(a) = &f.decls[1].kind else {
        panic!()
    };
    let AsmStmt::Insn { operands, .. } = &a.body.stmts[0] else {
        panic!()
    };
    assert!(matches!(&operands[0], Expr::Register { name, .. } if name == "s"));
    let Expr::Binary { lhs, .. } = &operands[1] else {
        panic!()
    };
    assert!(matches!(&**lhs, Expr::Field { name, .. } if name.name == "$size"));
    // a bare `.$` is still an error
    assert!(!titles(&parse("X const = A.$\n")).is_empty());
}

#[test]
fn else_if_while_continue() {
    let f = clean("f fn {\n  if a {\n    x()\n  } else if b {\n    y()\n  } else if c {\n    z()\n  } else {\n    w()\n  }\n  while a < 3 {\n    continue\n  }\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    let Stmt::If(i) = &f.body.stmts[0] else { panic!() };
    let Some(Else::If(i2)) = &i.otherwise else { panic!() };
    let Some(Else::If(i3)) = &i2.otherwise else { panic!() };
    assert!(matches!(i3.otherwise, Some(Else::Block(_))));
    let Stmt::While { body, .. } = &f.body.stmts[1] else { panic!() };
    assert!(matches!(body.stmts[0], Stmt::Continue(_)));
    clean("f fn {\n  const if A {\n    x()\n  } else if B {\n    y()\n  }\n  const for i < 2 { continue }\n}\n");
}

#[test]
fn fn_pointer_types() {
    let p = parse(
        "T static [4 fn(u32, ptr u8) u32]\nH static fn(u32)\nap fn(f: fn(u32) u32, x: u32) fn() u32 {\n}\n",
    );
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    let DeclKind::Static(t) = &p.file.decls[0].kind else { panic!() };
    assert!(t.ty.is_array() && t.ty.name.name == "fn");
    let sig = t.ty.sig.as_ref().unwrap();
    assert_eq!(sig.params.len(), 2);
    assert_eq!(sig.ret.as_ref().unwrap().name.name, "u32");
    let DeclKind::Static(h) = &p.file.decls[1].kind else { panic!() };
    assert!(h.ty.sig.as_ref().unwrap().ret.is_none());
    let DeclKind::Fn(f) = &p.file.decls[2].kind else { panic!() };
    assert!(f.params[0].ty.as_ref().unwrap().sig.is_some());
    assert!(f.ret.as_ref().unwrap().sig.is_some());
}

#[test]
fn let_takes_an_optional_type_annotation() {
    let f = clean("f fn {\n  let a = 1\n  let b: u32 = 1\n  let c: ptr [4 S] = x | 4\n  let d: fn(u32) u32 = g\n}\n");
    let DeclKind::Fn(f) = &f.decls[0].kind else {
        panic!()
    };
    let ty = |i: usize| match &f.body.stmts[i] {
        Stmt::Let { ty, .. } => ty.clone(),
        _ => panic!(),
    };
    assert!(ty(0).is_none());
    assert_eq!(ty(1).unwrap().name.name, "u32");
    let c = ty(2).unwrap();
    assert_eq!(c.name.name, "ptr");
    assert!(c.pointee.unwrap().len.is_some());
    assert!(ty(3).unwrap().sig.is_some());
}
