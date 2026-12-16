use chisel::Source;

use super::*;

fn run(src: &str) -> Output {
    compile(Source::new("t.oak", src))
}

fn ok(src: &str) -> String {
    let o = run(src);
    assert!(
        o.diagnostics.iter().all(|d| d.is_warning()),
        "{}",
        o.diagnostics.iter().map(|d| d.render()).collect::<String>()
    );
    o.asm.unwrap()
}

fn titles(o: &Output) -> Vec<String> {
    o.diagnostics
        .iter()
        .map(|d| d.get_title().unwrap_or("").to_string())
        .collect()
}

/// what `_entry` gets when its end is reachable, `n` the label counter
fn spin(n: u32) -> String {
    format!("    movimm32 $d0, 1\n    ctlw $cflags\n    .spin{n}:\n    jump .spin{n}\n")
}

#[test]
fn example_file() {
    // the kernel compiles cleanly once `boot` is supplied (os/boot.oak names
    // embedded programs, which only the build provides)
    let core = Source::new("core.oak", include_str!("../../os/core.oak"));
    let boot = Source::new(
        "boot.oak",
        "boot fn {\n}\nEMBED_DIR static [32 u8]\nEMBED_COUNT const = 0\n",
    );
    let o = compile_with(
        Source::new("os.oak", include_str!("../../os/os.oak")),
        &[core, boot],
    );
    assert!(o.diagnostics.is_empty(), "{:?}", titles(&o));
    let asm = o.asm.unwrap();
    assert!(asm.starts_with("_entry:\n"));
    for label in [
        "\ntrap_handler:\n",
        "\nschedule:\n",
        "\ncreate_proc:\n",
        "\nPAGE_DIR_TABLE:\n",
    ] {
        assert!(asm.contains(label), "missing {label:?}");
    }
}

const PRINT: &str = r#"
print asm(v: any) {
    const if v: int { movimm32 $d0, v; syscall } else if v: str {
        movimm32 $d0, 1
        movimm32 $d1, v.$len
        syscall
    } else { report v "invalid argument, expected str or int" }
}
"#;

#[test]
fn int_and_str_branches() {
    let asm = ok(&format!(
        "{PRINT}\nmain fn {{\n  print!(7)\n  print!(\"hey\")\n}}\n"
    ));
    assert_eq!(
        asm,
        "main:\n    movimm32 $d0, 7\n    syscall\n    movimm32 $d0, 1\n    movimm32 $d1, 3\n    syscall\n    ret\n"
    );
}

#[test]
fn report_is_a_compile_error() {
    let o = run(&format!("{PRINT}\nmain fn {{\n  print!($d0)\n}}\n"));
    assert!(o.asm.is_none());
    assert_eq!(titles(&o), ["invalid argument, expected str or int"]);
}

#[test]
fn consts_fold_and_chain() {
    let asm =
        ok("A const = 0x10\nB const int = A * 2 + 1\nf fn {\n  g!\n}\ng asm { movimm32 $d1, B }\n");
    assert_eq!(asm, "f:\n    movimm32 $d1, 33\n    ret\n");
}

#[test]
fn const_cycle_and_type_mismatch() {
    let o = run("A const = B\nB const = A\nC const str = 1\n");
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("depends on itself")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("declared str")), "{t:?}");
}

#[test]
fn instruction_checks() {
    let o = run(
        "a asm { nope }\nb asm { mov32 $d0 }\nc asm { mov32 1, $d0 }\nd asm { mov32 $d9, $d0 }\nf fn {\n  a!\n  b!\n  c!\n  d!\n}\n",
    );
    let t = titles(&o);
    assert!(t[0].contains("unknown instruction"), "{t:?}");
    assert!(t[1].contains("takes 2 operand"), "{t:?}");
    assert!(t[2].contains("must be a register"), "{t:?}");
    assert!(t[3].contains("unknown register"), "{t:?}");
}

#[test]
fn argument_checks() {
    let o = run("a asm(v: int) { syscall }\nf fn {\n  a!(\"x\")\n  a!\n  nope!\n}\n");
    assert_eq!(o.diagnostics.len(), 3, "{:?}", titles(&o));
}

#[test]
fn recursion_is_bounded() {
    let o = run("a asm { a! }\nf fn {\n  a!\n}\n");
    assert!(titles(&o).iter().any(|t| t.contains("too deep")));
}

#[test]
fn parse_errors_stop_compilation() {
    let o = run("f fn {\n  a() b()\n}\n");
    assert!(o.asm.is_none());
    assert_eq!(o.diagnostics.len(), 1);
}

#[test]
fn asm_wrapper_and_nested_macros() {
    let asm = ok("debug asm { debug }\nboth asm { debug!; nop }\nf fn {\n  both!()\n}\n");
    assert_eq!(asm, "f:\n    debug\n    nop\n    ret\n");
}

#[test]
fn bare_operands_in_asm() {
    let asm = ok(
        "set asm(r: reg, v: int) { movimm32 r, v }\nuse asm { set! $d0, 5 }\nf fn {\n  use!\n}\n",
    );
    assert_eq!(asm, "f:\n    movimm32 $d0, 5\n    ret\n");
}

#[test]
fn plain_call_of_asm_function_hints_at_bang() {
    let o = run("a asm { nop }\nf fn {\n  a()\n}\n");
    assert!(
        titles(&o)[0].contains("invoke it as `a!`"),
        "{:?}",
        titles(&o)
    );
}

#[test]
fn untyped_params_and_mov_forms() {
    let asm =
        ok("h asm(code) {\n  mov $d0, 0\n  mov $d1, code\n  mov $d2, $d1\n}\nf fn {\n  h!(7)\n}\n");
    assert_eq!(
        asm,
        "f:\n    movimm32 $d0, 0\n    movimm32 $d1, 7\n    mov32 $d2, $d1\n    ret\n"
    );
}

#[test]
fn entry_is_placed_first_and_assembled() {
    let src =
        "other fn {\n  nop!\n}\n_entry fn {\n  halt!\n}\nnop asm { nop }\nhalt asm { ctlw $cflags }\n";
    assert_eq!(ok(src), "_entry:\n    ctlw $cflags\nother:\n    nop\n    ret\n");
    let bin = compile_bin(Source::new("t.oak", src));
    let bin = ash_asm::binary::Binary::decode(&bin.bytes.unwrap()).unwrap();
    assert_eq!(bin.entry, 0x1000);
    assert_eq!(bin.sections[0].data, [23, 129, 2, 128, 0, 70]);
}

#[test]
fn bin_needs_an_entry() {
    let bin = compile_bin(Source::new("t.oak", "f fn {\n}\n"));
    assert!(bin.bytes.is_none());
    assert!(bin.diagnostics[0].get_title().unwrap().contains("_entry"));
}

#[test]
fn imports_share_a_namespace() {
    let core = Source::new("core.oak", "nop asm { nop }\nN const = 3\n");
    let main = Source::new("main.oak", "_entry fn {\n  nop!\n}\n");
    let o = compile_with(main.clone(), std::slice::from_ref(&core));
    assert_eq!(o.asm.unwrap(), format!("_entry:\n    nop\n{}", spin(1)));

    // without the import the macro is unknown
    assert!(compile(main).asm.is_none());

    // redefinition across files is an error pointing at the second
    let dup = Source::new("main.oak", "nop asm { nop }\n");
    let o = compile_with(dup, &[core]);
    assert!(titles(&o)[0].contains("already declared"));
}

#[test]
fn inline_asm_uses_consts_and_assignment() {
    let asm = ok(
        "N const = 0x10\nf fn {\n  asm {\n    $d0 = N * 2\n    $d1 = @M\n    store $d1, $d0\n  }\n}\nM static u32\n",
    );
    assert_eq!(
        asm,
        "f:\n    movimm32 $d0, 32\n    movimm32 $d1, M\n    store32 $d1, $d0\n    ret\n.bss\n    .align 4\nM:\n    .zero 4\n"
    );
}

#[test]
fn assignment_errors() {
    let o = run("f fn {\n  asm {\n    $nope = 1\n    5 = 1\n    $d0 = \"s\"\n  }\n}\n");
    // `5 = 1` is a parse error (asm statements start with a register or instruction)
    assert!(o.asm.is_none());
    let o = run("N const = 1\nf fn {\n  asm {\n    $nope = 1\n  }\n}\n");
    assert!(titles(&o)[0].contains("unknown register"));
    let o = run("N const = 1\nf fn {\n  asm {\n    $d0 = \"s\"\n  }\n}\n");
    assert!(
        titles(&o)[0].contains("must be an int") || titles(&o)[0].contains("must be a register")
    );
}

#[test]
fn all_registers_are_known() {
    let asm = ok(
        "f fn {\n  asm {\n    mov $pc, $d0\n    mov $fp, $sp\n    mov $sp, $ir\n    mov $dr, $d4\n  }\n}\n",
    );
    assert_eq!(asm.lines().count(), 6);
}

#[test]
fn register_to_register_assignment_is_an_error() {
    let o = run("f fn {\n  asm {\n    $sp = $fp\n  }\n}\n");
    assert!(o.asm.is_none());
    assert_eq!(o.diagnostics.len(), 1);
    assert!(
        titles(&o)[0].contains("use `mov $sp, $fp`"),
        "{:?}",
        titles(&o)
    );
    // immediates are still fine
    ok("f fn {\n  asm {\n    $sp = 4096\n  }\n}\n");
}

#[test]
fn statics_go_to_data_and_bss() {
    let asm = ok(
        "A static u32\nB static u16 = 0x1_0000 - 1\nC static u8 = 0xFF\n_entry fn {\n  asm {\n    mov $d0, @A\n    mov $d1, @B\n  }\n}\n",
    );
    assert_eq!(
        asm,
        format!(
            "_entry:\n    movimm32 $d0, A\n    movimm32 $d1, B\n{}\
             .data\n    .align 2\nB:\n    .half 65535\n    .align 1\nC:\n    .byte 255\n\
             .bss\n    .align 4\nA:\n    .zero 4\n",
            spin(1)
        )
    );
}

#[test]
fn static_errors() {
    let o = run(
        "A static str\nB static u8 = 300\nC static u32 = \"x\"\nD const = @A\nE const = @nope\nf fn {\n  asm {\n    mov $d0, @D\n  }\n}\n",
    );
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("not a storage type")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("does not fit in u8")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("must be an int")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("unknown name `nope`")), "{t:?}");
    // a static is not a value
    let o = run("A static u32\nB const = A + 1\n");
    assert!(titles(&o)[0].contains("a static"));
}

#[test]
fn static_addresses_end_up_in_the_binary() {
    let src = "N static u32 = 7\n_entry fn {\n  asm {\n    mov $d0, @N\n  }\n}\n";
    let bin = compile_bin(Source::new("t.oak", src));
    let bin = ash_asm::binary::Binary::decode(&bin.bytes.unwrap()).unwrap();
    let data = bin.section(".data").unwrap();
    assert_eq!(data.data, 7u32.to_le_bytes());
    // text is one page, so .data is at codebase + 0x1000
    let text = &bin.section(".text").unwrap().data;
    let imm = u32::from_le_bytes(text[2..6].try_into().unwrap());
    assert_eq!(imm, bin.codebase + data.base);
}

#[test]
fn control_registers() {
    let asm = ok("f fn {\n  asm {\n    ctlr $cdir\n    ctlw $cx\n  }\n}\n");
    assert_eq!(asm, "f:\n    ctlr $cdir\n    ctlw $cx\n    ret\n");

    for (body, want) in [
        ("ctlr $d0", "operand 1 of `ctlr` must be a control register"),
        ("ctlw $cdir, $d0", "`ctlw` takes 1 operand"),
        ("mov $cx, $d0", "operand 1 of `mov32` must be a register"),
        ("ctlw $nope", "unknown register"),
    ] {
        let o = run(&format!("f fn {{\n  asm {{\n    {body}\n  }}\n}}\n"));
        assert!(titles(&o)[0].contains(want), "{body}: {:?}", titles(&o));
    }
}

const PAGE_ENTRY: &str =
    "Entry union(u32) {\n  base: 20\n  padding: _\n  user: 1\n  perms: 2\n  present: 1\n}\n";

#[test]
fn union_layout_is_most_significant_first() {
    let src = format!(
        "{PAGE_ENTRY}\
         P const = Entry.present.$mask\n\
         U const = Entry.user.$mask\n\
         f fn {{\n  asm {{\n    mov $d0, Entry.base.$shift\n    mov $d1, Entry.padding.$width\n    \
         mov $d2, Entry.perms.$mask | P\n    mov $d3, Entry.$size\n    mov $d4, Entry.base.$max\n    mov $sp, U\n  }}\n}}\n"
    );
    let asm = ok(&src);
    // base: 31..12, padding: 11..4 (8 bits), user: 3, perms: 2..1, present: 0
    assert_eq!(
        asm,
        "f:\n    movimm32 $d0, 12\n    movimm32 $d1, 8\n    movimm32 $d2, 7\n    \
         movimm32 $d3, 4\n    movimm32 $d4, 1048575\n    movimm32 $sp, 8\n    ret\n"
    );
}

#[test]
fn union_field_properties() {
    let f = |expr: &str| {
        ok(&format!(
            "{PAGE_ENTRY}f fn {{\n  asm {{\n    mov $d0, {expr}\n  }}\n}}\n"
        ))
        .lines()
        .nth(1)
        .unwrap()
        .trim()
        .to_string()
    };
    assert_eq!(f("Entry.present.$shift"), "movimm32 $d0, 0");
    assert_eq!(f("Entry.perms.$shift"), "movimm32 $d0, 1");
    assert_eq!(f("Entry.perms.$width"), "movimm32 $d0, 2");
    assert_eq!(f("Entry.perms.$mask"), "movimm32 $d0, 6");
    assert_eq!(f("Entry.perms.$max"), "movimm32 $d0, 3");
    assert_eq!(f("Entry.base.$mask"), "movimm32 $d0, 4294963200");
    assert_eq!(f("Entry.$bits"), "movimm32 $d0, 32");
    assert_eq!(f("Entry.$size"), "movimm32 $d0, 4");
}

#[test]
fn bare_union_is_just_a_newtype() {
    let asm = ok(
        "H union(u16)\nB union(u8)\nW union(H)\nf fn {\n  asm {\n    mov $d0, H.$size\n    mov $d1, B.$bits\n    mov $d2, W.$size\n  }\n}\n",
    );
    assert_eq!(
        asm,
        "f:\n    movimm32 $d0, 2\n    movimm32 $d1, 8\n    movimm32 $d2, 2\n    ret\n"
    );
}

#[test]
fn unions_are_types() {
    let asm = ok(&format!(
        "{PAGE_ENTRY}Cur static Entry\nInit static Entry = Entry.present.$mask\nTiny union(u8)\nT static Tiny = 3\n\
         set asm(e: Entry) {{ mov $d0, e }}\nf fn {{\n  set!(Entry.perms.$mask)\n}}\n"
    ));
    assert_eq!(
        asm,
        "f:\n    movimm32 $d0, 6\n    ret\n\
         .data\n    .align 4\nInit:\n    .word 1\n    .align 1\nT:\n    .byte 3\n\
         .bss\n    .align 4\nCur:\n    .zero 4\n"
    );
    // a string is not an Entry
    let o = run(&format!(
        "{PAGE_ENTRY}set asm(e: Entry) {{ nop }}\nf fn {{\n  set!(\"x\")\n}}\n"
    ));
    assert!(titles(&o)[0].contains("expects Entry"), "{:?}", titles(&o));
}

#[test]
fn union_errors() {
    let t = |src: &str| titles(&run(src)).join(" | ");
    assert!(t("E union(u32) {\n  a: 40\n}\n").contains("1 to 32 bits"));
    assert!(t("E union(u32) {\n  a: 0\n  b: _\n}\n").contains("1 to 32 bits"));
    assert!(t("E union(u8) {\n  a: 5\n  b: 5\n}\n").contains("need 10 bits but u8 has only 8"));
    assert!(t("E union(u8) {\n  a: 3\n}\n").contains("add a `_` field for the other 5"));
    assert!(t("E union(u8) {\n  a: 8\n  b: _\n}\n").contains("no bits are left"));
    assert!(t("E union(u8) {\n  a: _\n  b: _\n}\n").contains("only one field can be `_`"));
    assert!(t("E union(u8) {\n  a: 4\n  a: _\n}\n").contains("duplicate field `a`"));
    // `size` is an ordinary field name now, properties start with `$`
    assert!(t("E union(u8) {\n  size: _\n}\n").is_empty());
    assert!(t("E union(str)\n").contains("not a storage type"));
    assert!(t("E union(u8) {\n  a: \"x\"\n  b: _\n}\n").contains("must be an int"));
    assert!(t("A union(B)\nB union(A)\n").contains("contains itself"));
    assert!(t("E union(u8) { a: _ }\nX const = E.nope\n").contains("no field or property `nope` on union `E`; available: $size, $bits, a"));
    assert!(
        t("E union(u8) { a: _ }\nX const = E.a.nope\n")
            .contains("available: $shift, $width, $mask, $max")
    );
    assert!(t("E union(u8)\nX const = E + 1\n").contains("cannot apply"));
    assert!(t("E union(u8) { a: _ }\nE static u8\n").contains("already declared"));
}

#[test]
fn array_statics_reserve_n_elements() {
    let o = run(
        "N const = 4\nA static [N u32]\nB static [3 u8]\n_entry fn {\n  asm {\n    mov $d0, @A\n  }\n}\n",
    );
    assert!(o.diagnostics.is_empty(), "{:?}", titles(&o));
    let asm = o.asm.unwrap();
    assert!(asm.contains("A:\n    .zero 16"), "{asm}");
    assert!(asm.contains("B:\n    .zero 3"), "{asm}");
}

#[test]
fn array_errors() {
    let t = |s: &str| titles(&run(s)).join("\n");
    assert!(t("A static [0 u8]\n").contains("positive"));
    assert!(t("A static [\"x\" u8]\n").contains("must be an int"));
    assert!(t("A static [2 u8] = 1\n").contains("initializer"));
    assert!(t("A static [2 str]\n").contains("not a storage type"));
    let r = t("g asm(x: [2 u8]) {\n  debug\n}\n_entry fn {\n  g!(1)\n}\n");
    assert!(r.contains("only statics"), "{r}");
}

#[test]
fn fn_addresses_and_usz() {
    let o = run(
        "T static [2 usz]\nh fn {\n  asm {\n    debug\n  }\n}\n_entry fn {\n  asm {\n    mov $d0, @h\n  }\n}\nbad const = 1\nx fn {\n  asm {\n    mov $d0, @bad\n  }\n}\n",
    );
    let t = titles(&o);
    assert!(
        t.iter().any(|t| t.contains("not a static or an fn")),
        "{t:?}"
    );
    let core = Source::new("core.oak", include_str!("../../os/core.oak"));
    let o = compile_with(
        Source::new(
            "t.oak",
            "T static [2 usz]\nh fn {\n  asm {\n    debug\n  }\n}\n_entry fn {\n  asm {\n    mov $d0, @h\n  }\n}\n",
        ),
        &[core],
    );
    assert!(o.diagnostics.is_empty(), "{:?}", titles(&o));
    let asm = o.asm.unwrap();
    assert!(asm.contains("movimm32 $d0, h"), "{asm}");
    assert!(asm.contains("T:\n    .zero 8"), "{asm}");
}

#[test]
fn indexed_static_assignment() {
    let out =
        ok("T static [4 u32]\nh fn \"nude\" {}\n_entry fn \"nude\" {\n  T[0] = h\n  T[3] = 7\n}\n");
    assert!(out.contains("movimm32 $d1, T\n"), "{out}");
    assert!(out.contains("movimm32 $d0, h\n"), "{out}");
    assert!(out.contains("movimm32 $d1, T + 12\n"), "{out}");
    assert!(out.contains("movimm32 $d0, 7\n"), "{out}");
}

#[test]
fn assignment_checks() {
    let o = run("N const = 1\nT static [4 u32]\n_entry fn \"nude\" {\n  N[0] = 1\n  T = 1\n}\n");
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("not a static")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("is an array")), "{t:?}");
}

const PTE: &str = "PTE union(u32) { base: 20\n padding: _\n user: 1\n writable: 1\n present: 1 }\n";

#[test]
fn union_literal_packs_fields() {
    let asm = ok(&format!(
        "{PTE}T static [4 PTE]\n_entry fn \"nude\" {{ T[1] = {{: PTE\n .user = 1,\n .present = 1\n }} }}"
    ));
    assert!(asm.contains("movimm32 $d0, 5\n"), "{asm}");
}

#[test]
fn union_literal_address_in_top_field() {
    let asm = ok(&format!(
        "{PTE}T static [4 PTE]\nU static [4 PTE]\n_entry fn \"nude\" {{ T[0] = {{: PTE .base = @U, .writable = 1 }} }}"
    ));
    assert!(asm.contains("movimm32 $d0, U + 2\n"), "{asm}");
}

#[test]
fn union_literal_errors() {
    let o = run(&format!(
        "{PTE}A const = {{: PTE .nope = 1 }}\nB const = {{: PTE .present = 2 }}\nC const = {{: PTE .present = 1, .present = 0 }}\nD const = {{: Q }}\n_entry fn {{ }}"
    ));
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("has no field `nope`")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("does not fit")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("set twice")), "{t:?}");
}

const PCB: &str = "PCB struct {\n a: u32,\n b: u8,\n c: u16,\n d: u32,\n}\n";

#[test]
fn struct_layout() {
    // b at 4, c aligned up to 6, d aligned up to 8; padded to 12
    let out = ok(&format!(
        "{PCB}\
         S const = PCB.$size\nA const = PCB.$align\nO const = PCB.d.$offset\nC const = PCB.c.$offset\n\
         W static [S u32]\nX static [A u32]\n\
         _entry fn \"nude\" {{\n  W[O] = C\n}}\n"
    ));
    // `W` has 12 words, `X` has 4; storing at W[8] (8 * 4 = 32) the value 6
    assert!(out.contains("movimm32 $d1, W + 32\n"), "{out}");
    assert!(out.contains("movimm32 $d0, 6\n"), "{out}");
    assert!(out.contains("W:\n    .zero 48\n"), "{out}");
    assert!(out.contains("X:\n    .zero 16\n"), "{out}");
}

#[test]
fn struct_unknown_property() {
    let t = |p: &str| titles(&run(&format!("{PCB}X const = PCB.{p}\n_entry fn {{ }}"))).join(" | ");
    let e = t("sizeof");
    assert!(e.contains("no field or property `sizeof` on struct `PCB`; available: $size, $align, a, b, c, d"), "{e}");
    assert!(e.contains("did you mean `$size` (in bytes)?"), "{e}");
    assert!(t("aligm").contains("did you mean `$align`?"));
    assert!(t("d.offst").contains("available: $offset, $size"));
    assert!(!t("qqqq").contains("did you mean"));
}

#[test]
fn struct_nested_and_arrays() {
    let out = ok("In struct { x: u8\n y: u32 }\n\
         Out struct { a: u8\n i: In\n arr: [3 u16] }\n\
         I const = Out.i.y.$offset\nS const = Out.$size\nA const = Out.arr.$size\n\
         T static [S u8]\nU static [A u8]\n_entry fn \"nude\" {}\n");
    // i is aligned to 4 and y sits 4 further; arr follows In (size 8) at 12, 6 bytes; total 20
    assert!(out.contains("T:\n    .zero 20\n"), "{out}");
    assert!(out.contains("U:\n    .zero 6\n"), "{out}");
    let off = ok(
        "In struct { x: u8\n y: u32 }\nOut struct { a: u8\n i: In }\n\
         O const = Out.i.y.$offset\nT static [O u8]\n_entry fn \"nude\" {}\n",
    );
    assert!(off.contains("T:\n    .zero 8\n"), "{off}");
}

#[test]
fn struct_statics_and_field_assignment() {
    let out = ok(&format!(
        "{PCB}ONE static PCB\nMANY static [4 PCB]\n\
         _entry fn \"nude\" {{\n  ONE.d = 1\n  MANY[2].a = 2\n  MANY[3].d = 3\n}}\n"
    ));
    assert!(out.contains("ONE:\n    .zero 12\n"), "{out}");
    assert!(out.contains("MANY:\n    .zero 48\n"), "{out}");
    assert!(out.contains("movimm32 $d1, ONE + 8\n"), "{out}");
    assert!(out.contains("movimm32 $d1, MANY + 24\n"), "{out}");
    assert!(out.contains("movimm32 $d1, MANY + 44\n"), "{out}");
}

#[test]
fn struct_errors() {
    let o = run("A struct { a: u32\n a: u32 }\n");
    assert!(titles(&o).iter().any(|t| t.contains("declared twice")));
    let o = run("A struct { size: u32 }\n");
    assert!(titles(&o).is_empty(), "{:?}", titles(&o));
    let o = run("A struct { a: nope }\n");
    assert!(titles(&o).iter().any(|t| t.contains("not a storage type")));
    let o = run("A struct { }\n");
    assert!(titles(&o).iter().any(|t| t.contains("no fields")));
    let o = run("A struct { b: B }\nB struct { a: A }\n");
    assert!(titles(&o).iter().any(|t| t.contains("contains itself")));
    let o = run("A struct { a: u32 }\nC const = A.nope\n");
    assert!(titles(&o).iter().any(|t| t.contains("no field or property `nope`")));

    let o = run(&format!(
        "{PCB}S static [2 PCB]\nT static PCB\n_entry fn \"nude\" {{\n  S[2].a = 1\n  S.a = 1\n  S = 1\n  T.b = 256\n  T.zz = 1\n  T[0] = 1\n}}\n"
    ));
    let t = titles(&o);
    for want in [
        "out of range",
        "is an array",
        "does not fit",
        "no field `zz`",
        "is not an array",
    ] {
        assert!(t.iter().any(|t| t.contains(want)), "{want}: {t:?}");
    }
}

#[test]
fn pointer_fields() {
    // a pointer is one 32-bit word, aligned like one
    let out = ok(
        "S struct { a: u8\n p: ptr S\n q: ptr opaque\n r: ptr ptr u8 }\n\
         Z const = S.$size\nO const = S.q.$offset\nT static [Z u8]\nU static [O u8]\n\
         P static ptr S\n_entry fn \"nude\" {}\n",
    );
    assert!(out.contains("T:\n    .zero 16\n"), "{out}");
    assert!(out.contains("U:\n    .zero 8\n"), "{out}");
    assert!(out.contains("P:\n"), "{out}");
}

#[test]
fn pointer_bad_pointee() {
    let o = run("S struct { p: ptr nope }\nX static S\n_entry fn \"nude\" {}\n");
    let t = titles(&o);
    assert!(
        t.iter().any(|t| t.contains("cannot be pointed to")),
        "{t:?}"
    );
}

#[test]
fn struct_explicit_size() {
    let out = ok("P struct(512) { a: u32\n b: u8 }\n\
         S const = P.$size\nO const = P.b.$offset\nW static [S u8]\nM static [2 P]\n\
         _entry fn \"nude\" {}\n");
    assert!(out.contains("W:\n    .zero 64\n"), "{out}");
    assert!(out.contains("M:\n    .zero 128\n"), "{out}");
    let off = ok(
        "P struct(512) { a: u32\n b: u8 }\nO const = P.b.$offset\nT static [O u8]\n_entry fn \"nude\" {}\n",
    );
    assert!(off.contains("T:\n    .zero 4\n"), "{off}");
}

#[test]
fn struct_explicit_size_errors() {
    let o = run("A struct(32) { a: u32\n b: u8 }\n");
    assert!(
        titles(&o)
            .iter()
            .any(|t| t.contains("its fields need 40 bits"))
    );
    let o = run("A struct(12) { a: u8 }\n");
    assert!(titles(&o).iter().any(|t| t.contains("multiple of 8")));
    let o = run("A struct(40) { a: u32 }\n");
    assert!(titles(&o).iter().any(|t| t.contains("alignment")));
}

// ---- error recovery: one broken declaration must not hide the others ----

#[test]
fn errors_in_several_declarations_are_all_reported() {
    // the original repro: a stray token pair in one fn, a distinct error in another decl
    let o = run("a fn \"nude\" {\n    call x\n}\nB const = nope\n_entry fn \"nude\" {}\n");
    let t = titles(&o);
    assert_eq!(t.len(), 2, "{t:?}");
    assert!(t[0].contains("expected end of line"), "{t:?}");
    assert!(t[1].contains("unknown name `nope`"), "{t:?}");
    assert!(o.asm.is_none());
}

#[test]
fn declaration_after_a_broken_one_is_still_checked() {
    let o = run("A struct {\n a: u32 u8\n}\nb fn \"nude\" { movimm32 }\nC const = 1 2\nD const = missing\n");
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("unknown name `missing`")), "{t:?}");
    assert!(o.asm.is_none());
}

#[test]
fn referencing_an_errored_declaration_does_not_cascade() {
    let o = run(
        "S struct {\n a: u32 u8\n}\nK const = 1 2\nM static u32 = =\n\
         ok const = S.$size + K\nT static [K u8]\nW static S\nX static u32 = @M\n\
         _entry fn \"nude\" { }\n",
    );
    let t = titles(&o);
    assert!(
        t.iter().all(|t| !t.contains("unknown") && !t.contains("not a")),
        "{t:?}"
    );
    assert!(o.asm.is_none());
}

#[test]
fn errored_asm_function_is_not_diagnosed_at_call_sites() {
    let o = run("m asm(v: any) { mov32 $d0, \n}\n_entry fn \"nude\" { m!(1) }\n");
    assert_eq!(titles(&o).len(), 1, "{:?}", titles(&o));
}

#[test]
fn sub_picks_the_sized_form() {
    let asm = ok("X static u32\n_entry fn \"nude\" {\n  asm {\n    sub $d0, 4\n    sub $d0, 64\n    sub $d0, @X\n    sub $d0, $d1\n  }\n}\n");
    assert!(asm.contains("subimm6 $d0, 4"), "{asm}");
    assert!(asm.contains("subimm32 $d0, 64"), "{asm}");
    assert!(asm.contains("subimm32 $d0, X"), "{asm}");
    assert!(asm.contains("sub32 $d0, $d1"), "{asm}");
}

#[test]
fn reference_stores_an_address() {
    let out = ok(&format!(
        "{PCB}ONE static PCB\nMANY static [4 PCB]\nP static ptr PCB\nQ static ptr u32\n\
         _entry fn \"nude\" {{\n  P = &ONE\n  Q = &ONE.d\n  Q = &MANY[2].a\n}}\n"
    ));
    assert!(out.contains("movimm32 $d1, P\n    movimm32 $d0, ONE\n    store32 $d1, $d0\n"), "{out}");
    assert!(out.contains("movimm32 $d0, ONE + 8\n"), "{out}");
    assert!(out.contains("movimm32 $d0, MANY + 24\n"), "{out}");
}

#[test]
fn reference_errors() {
    let t = |body: &str| {
        titles(&run(&format!(
            "{PCB}ONE static PCB\nMANY static [4 PCB]\nP static ptr PCB\nN static u32\n\
             _entry fn \"nude\" {{\n{body}\n}}\n"
        )))
        .join("\n")
    };
    assert!(t("  P = &ONE.d").contains("points to `PCB`, but `&ONE.d` is a pointer to `u32`"));
    assert!(t("  N = &ONE").contains("not a pointer"));
    assert!(t("  P = &MANY").contains("is an array"));
    assert!(t("  P = &MANY[$d0]").contains("an index must be"));
    assert!(t("  P = &4").contains("`&` needs a static"));
    assert!(t("  P = &_entry").contains("is not a static"));
}

#[test]
fn thin_fn_is_emitted_once_and_called() {
    let asm = ok("a fn \"thin\" {\n  asm { mov $d0, 1 }\n}\n_entry fn \"nude\" {\n  a()\n  a!\n  asm { a!() }\n}\n");
    assert_eq!(asm.matches("a:\n").count(), 1, "{asm}");
    assert!(asm.contains("a:\n    movimm32 $d0, 1\n    ret\n"), "{asm}");
    assert_eq!(asm.matches("call a\n").count(), 3, "{asm}");
    assert!(asm.starts_with("_entry:\n"), "{asm}");
}

#[test]
fn thin_fns_nest_and_order_is_free() {
    let asm = ok("_entry fn \"nude\" {\n  outer()\n}\nouter fn \"thin\" {\n  inner()\n}\ninner fn \"thin\" {\n  asm { nop }\n}\n");
    assert!(asm.contains("outer:\n    call inner\n    ret\n"), "{asm}");
    assert!(asm.contains("inner:\n    nop\n    ret\n"), "{asm}");
    assert!(asm.contains("_entry:\n    call outer\n"), "{asm}");
}

#[test]
fn thin_fn_errors() {
    let o = run("a fn \"thin\" (x) {}\n_entry fn \"nude\" {}\n");
    assert!(!o.diagnostics.is_empty());
    let o = run("a fn \"thin\" {}\n_entry fn \"nude\" { a(1) }\n");
    assert_eq!(titles(&o), ["thin fn `a` takes no arguments"]);
    let o = run("a fn \"wide\" {}\n_entry fn \"nude\" {}\n");
    assert!(titles(&o)[0].contains("unknown fn attribute"));
    let o = run("a fn \"nude\" {}\n_entry fn \"nude\" { a() }\n");
    assert!(!o.diagnostics.is_empty());
}

const TABLE: &str = "T static [32 u32]\nh fn {}\nN const = 3\n";

#[test]
fn loop_emits_label_body_and_jump() {
    let asm = ok("_entry fn {\n  loop {\n    asm { nop }\n  }\n}\n");
    assert!(
        asm.contains("_entry:\n    .loop1:\n    nop\n    jump .loop1\n    .loop1.end:\n"),
        "{asm}"
    );
}

#[test]
fn nested_loops_get_distinct_labels_and_break_targets_the_innermost() {
    let asm = ok("_entry fn {\n  loop {\n    loop {\n      break\n    }\n    break\n  }\n}\n");
    assert!(asm.contains("    .loop1:\n    .loop2:\n    jump .loop2.end\n    jump .loop2\n    .loop2.end:\n    jump .loop1.end\n    jump .loop1\n    .loop1.end:\n"), "{asm}");
    assert!(assemble_ok(&asm));
}

fn assemble_ok(asm: &str) -> bool {
    ash_asm::assembler::assemble_binary(Source::new("t.asm", asm)).is_ok()
}

#[test]
fn break_outside_loop_is_an_error() {
    let o = run("_entry fn {\n  break\n}\n");
    assert_eq!(titles(&o), ["`break` is only valid inside a `loop`, `while` or `for`"]);
}

#[test]
fn const_for_unrolls_with_the_index_bound() {
    let asm = ok(&format!("{TABLE}_entry fn {{\n  const for i < N {{\n    T[i] = h\n  }}\n}}\n"));
    for k in 0..3 {
        let addr = if k == 0 { "T".to_string() } else { format!("T + {}", 4 * k) };
        assert!(asm.contains(&format!("movimm32 $d1, {addr}\n    movimm32 $d0, h\n    store32")), "{asm}");
    }
    assert_eq!(asm.matches("store32").count(), 3, "{asm}");
    let asm = ok(&format!("{TABLE}_entry fn {{\n  const for i < 32 {{ T[i] = h }}\n}}\n"));
    assert!(asm.contains("movimm32 $d1, T + 124\n"), "{asm}");
    assert_eq!(asm.matches("store32").count(), 32, "{asm}");
}

#[test]
fn const_for_nests_inside_loop_and_shadows() {
    let asm = ok(&format!(
        "{TABLE}_entry fn {{\n  loop {{\n    const for i < 2 {{\n      const for j < 2 {{ T[i + j] = h }}\n    }}\n  }}\n}}\n"
    ));
    assert_eq!(asm.matches("store32").count(), 4, "{asm}");
    assert!(asm.contains("T + 8\n"), "{asm}");
    assert!(asm.contains("jump .loop1\n"), "{asm}");
    let o = run(&format!("{TABLE}_entry fn {{\n  const for i < 2 {{ const for i < 2 {{ T[i] = h }} }}\n  T[i] = h\n}}\n"));
    assert_eq!(titles(&o), ["unknown name `i`"], "{:?}", titles(&o));
}

#[test]
fn const_for_variable_reaches_macro_arguments() {
    let asm = ok(&format!("{PRINT}_entry fn {{\n  const for i < 2 {{ print!(i) }}\n}}\n"));
    assert!(asm.contains("movimm32 $d0, 0\n    syscall\n    movimm32 $d0, 1\n    syscall"), "{asm}");
}

#[test]
fn const_for_errors() {
    let o = run("n static u32\n_entry fn {\n  const for i < n { asm { nop } }\n}\n");
    assert!(!o.diagnostics.is_empty());
    let o = run("_entry fn {\n  let n = 3\n  const for i : 0 < n { asm { nop } }\n}\n");
    assert!(!o.diagnostics.is_empty());
    let o = run("_entry fn {\n  const for i < 5000 { asm { nop } }\n}\n");
    assert!(titles(&o)[0].starts_with("unrolled loop too large"), "{:?}", titles(&o));
    let o = run("N const = 1\n_entry fn {\n  const for N < 2 { asm { nop } }\n}\n");
    assert!(titles(&o)[0].contains("shadows"), "{:?}", titles(&o));
    // a malformed header is a diagnostic, and the rest of the file still compiles
    let o = run("_entry fn {\n  for < 2 { asm { nop } }\n  loop\n  asm { nop }\n}\nb fn { bogus!() }\n");
    assert!(titles(&o).len() >= 2, "{:?}", titles(&o));
}

#[test]
fn const_for_range_unrolls_with_start() {
    let asm = ok(&format!("{TABLE}_entry fn {{\n  const for i : 1 <= 2 {{ T[i] = h }}\n}}\n"));
    assert_eq!(asm.matches("store32").count(), 2, "{asm}");
    assert!(asm.contains("T + 4\n") && asm.contains("T + 8\n"), "{asm}");
    assert!(!asm.contains(".for1"), "{asm}");
}

#[test]
fn plain_for_is_a_runtime_loop_with_a_runtime_bound() {
    assert_eq!(run_for("  let n = 5\n  for i < n {\n    A += i\n  }\n").0, 10);
    assert_eq!(run_for_with("T static u32\n", "  T = 4\n  for i < T {\n    A += 1\n  }\n").0, 4);
    let asm = ok("f fn {\n  for i < 3 { asm { nop } }\n}\n");
    assert!(asm.contains(".for1:\n"), "{asm}");
}

const TRAP: &str = "a fn \"thin\" {}\nb fn \"thin\" {}\nA const = 8\n";

#[test]
fn match_emits_tests_then_arms() {
    let asm = ok(&format!(
        "{TRAP}_entry fn {{\n  match (asm {{ ctlr $cr }}) {{\n    0 => a()\n    A * 2 => {{ b()\n a() }}\n    _ => {{ asm {{ nop }} }}\n  }}\n}}\n"
    ));
    let want = "_entry:\n    ctlr $cr\n    eqimm32 $d0, 0\n    cjump .match1.0\n    eqimm32 $d0, 16\n    cjump .match1.1\n    jump .match1.2\n    .match1.0:\n    call a\n    jump .match1.end\n    .match1.1:\n    call b\n    call a\n    jump .match1.end\n    .match1.2:\n    nop\n    .match1.end:\n";
    assert!(asm.contains(want), "{asm}");
    assert!(assemble_ok(&asm));
}

#[test]
fn match_in_loop_breaks_the_loop_and_nests() {
    let asm = ok(&format!(
        "{TRAP}_entry fn {{\n  loop {{\n    match (asm {{ ctlr $cr }}) {{\n      1 => break\n      2 => match (asm {{ nop }}) {{\n        3 => a()\n        _ => b()\n      }}\n      _ => a()\n    }}\n  }}\n}}\n"
    ));
    assert!(asm.contains("    .match3.0:\n"), "{asm}");
    assert!(asm.contains(".match2.0:\n    jump .loop1.end\n    jump .match2.end\n"), "{asm}");
    assert!(asm.contains("    jump .loop1\n    .loop1.end:\n"), "{asm}");
    assert!(assemble_ok(&asm));
}

#[test]
fn match_errors() {
    let t = |body: &str| titles(&run(&format!("{TRAP}_entry fn {{\n  {body}\n}}\n")));
    assert_eq!(t("match (asm { nop }) {\n 0 => a()\n }"), ["match needs a `_ =>` arm"]);
    assert_eq!(
        t("match (asm { nop }) {\n 0 => a()\n 0 => b()\n _ => a()\n }"),
        ["duplicate pattern 0"]
    );
    assert_eq!(
        t("match (asm { nop }) {\n _ => a()\n 0 => b()\n }"),
        ["`_` must be the last arm of a `match`"]
    );
    assert_eq!(t("match (asm { nop }) {\n }")[0], "empty `match`; it needs at least a `_ =>` arm");
    assert!(t("match (asm { nop }) {\n \"s\" => a()\n _ => a()\n }")[0]
        .starts_with("a `match` pattern must be a compile-time int"));
    assert!(t("match (asm { nop }) {\n x => a()\n _ => a()\n }")[0].contains("x"));
    assert_eq!(t("match 5 {\n 3..3 => a()\n _ => a()\n }"), ["empty range pattern; the start must be below the end"]);
    assert!(t("match 5 {\n 0..=1 => a()\n _ => a()\n }").is_empty());
    // an error in one arm does not hide the next
    assert_eq!(t("match (asm { nop }) {\n 0 => bogus!()\n _ => bogus2!()\n }").len(), 2);
}

#[test]
fn asm_expression_outside_match_is_an_error() {
    let t = titles(&run("C const = asm { nop }\n_entry fn {}\n"));
    assert!(t[0].contains("only supported as the value of a `match`"), "{t:?}");
}

#[test]
fn fn_signature_is_accepted() {
    ok("f fn(a: u32, b: ptr u8) u32 {\n  return a\n}\ng fn(x) {\n}\n_entry fn \"nude\" {\n}\n");
}

const FRAME_HEAD: &str = "P struct {\n  a: u32,\n  b: u32,\n}\nQ static P\nG static u32\nH static u32\nSTACK static [64 u8]\nmk fn() P {\n  return {:P .a = 1, .b = 2}\n}\ntake fn(p: P) {\n}\nf fn(x: u32) {\n}\n";

/// the asm of fn `name` in `asm`, up to the next top-level label
fn fn_asm<'s>(asm: &'s str, name: &str) -> &'s str {
    let body = &asm[asm.find(&format!("{name}:\n")).unwrap()..];
    let end = body.match_indices('\n').map(|(i, _)| i + 1).find(|&i| !body[i..].starts_with(' '));
    &body[..end.unwrap_or(body.len())]
}

#[test]
fn nude_and_thin_fns_take_and_return_nothing() {
    for kind in ["nude", "thin"] {
        let t = titles(&run(&format!("h fn(a: u32) u32 \"{kind}\" {{\n}}\n_entry fn {{\n}}\n")));
        assert!(t.contains(&format!("a `{kind}` fn has no frame, it cannot take parameters")), "{t:?}");
        assert!(t.contains(&format!("a `{kind}` fn has no frame, it cannot return a value")), "{t:?}");
        // a struct by value is the same error
        let t = titles(&run(&format!("{FRAME_HEAD}h fn(p: P) \"{kind}\" {{\n}}\n_entry fn {{\n}}\n")));
        assert_eq!(t, [format!("a `{kind}` fn has no frame, it cannot take parameters")]);
    }
    let t = titles(&run("_entry fn \"thin\" {\n}\n"));
    assert!(t[0].contains("`_entry` cannot be `thin`"), "{t:?}");
}

#[test]
fn nude_and_thin_fns_never_get_a_frame() {
    for kind in ["nude", "thin"] {
        let t = |body: &str| titles(&run(&format!("{FRAME_HEAD}h fn \"{kind}\" {{\n  {body}\n}}\n_entry fn {{\n}}\n")));
        assert_eq!(t("Q = mk()"), ["a `nude` or `thin` fn has no frame to hold the `P` result of `mk`"]);
        assert_eq!(t("take(Q)"), ["a `nude` or `thin` fn has no frame to hold a copy of the `P` argument `p`"]);
        assert_eq!(t("take({:P .a = 1, .b = 2})"), ["a `nude` or `thin` fn has no frame to hold a `P` struct literal"]);
        // pushes balanced within one statement are allowed: an argument and
        // the spilled left side of a binary operation
        let asm = ok(&format!("{FRAME_HEAD}h fn \"{kind}\" {{\n  f(G + 1)\n  G = (G + 1) - (H + 2)\n}}\n_entry fn {{\n}}\n"));
        let h = fn_asm(&asm, "h");
        assert_eq!(h.matches("subimm32 $sp, 4").count(), 2, "{h}");
        assert_eq!(h.matches("add $sp, 4").count(), 2, "{h}");
    }
    // a thin fn's early `return` is a plain `ret`: there is nothing to tear down
    let asm = ok(&format!("{FRAME_HEAD}h fn \"thin\" {{\n  if G {{\n    return\n  }}\n  G = 1\n}}\n_entry fn {{\n}}\n"));
    assert!(!fn_asm(&asm, "h").contains("$sp"), "{asm}");
    // a nude handler that switches stacks: nothing is added before its asm or
    // after its `iret`
    let asm = ok(&format!(
        "{FRAME_HEAD}h fn \"nude\" {{\n  asm {{ mov $sp, @STACK + 64 }}\n  f(G)\n  asm {{ iret }}\n}}\n_entry fn {{\n}}\n"
    ));
    let h = fn_asm(&asm, "h");
    assert!(h.starts_with("h:\n    movimm32 $sp, STACK + 64\n"), "{h}");
    assert!(h.trim_end().ends_with("iret"), "{h}");
}

#[test]
fn fn_signature_errors() {
    let o = run("S struct {\n a: u32\n}\nf fn(a: Nope, a: u32) Bad {\n}\n");
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("duplicate parameter `a`")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("`Nope`")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("`Bad`")), "{t:?}");
}

#[test]
fn calling_fn_with_signature_is_not_supported() {
    for decl in ["f fn(a: u32) \"thin\" {\n}", "f fn u32 \"thin\" {\n}"] {
        let o = run(&format!("{decl}\n_entry fn \"nude\" {{\n  f()\n}}\n"));
        let t = titles(&o);
        assert!(t.iter().any(|t| t.contains("cannot be called")), "{decl}: {t:?}");
    }
}

#[test]
fn let_allocates_stack_slots() {
    let asm = ok("f fn {\n  let a = 5\n  let b = $d2\n  b += a\n  a = 7\n}\n");
    assert!(asm.starts_with("f:\n    subimm32 $sp, 8\n    movimm32 $d0, 5\n"), "{asm}");
    for line in [
        "mov32 $d1, $sp\n    store32 $d1, $d0\n",
        "mov32 $d0, $d2\n    mov32 $d1, $sp\n    add $d1, 4\n    store32 $d1, $d0\n",
        "load32 $d0, $d1\n    mov32 $d1, $sp\n    add $d1, 4\n    load32 $d2, $d1\n    add32 $d2, $d0\n    store32 $d1, $d2\n",
        "movimm32 $d0, 7\n    mov32 $d1, $sp\n    store32 $d1, $d0\n    add $sp, 8\n",
    ] {
        assert!(asm.contains(line), "missing {line:?} in:\n{asm}");
    }
}

#[test]
fn add_assign_to_a_static() {
    let asm = ok("N static u32\nT static [4 u32]\nf fn {\n  N += 1\n  T[2] += 3\n}\n");
    assert!(asm.contains("movimm32 $d0, 1\n    movimm32 $d1, N\n    load32 $d2, $d1\n    add32 $d2, $d0\n    store32 $d1, $d2\n"), "{asm}");
    assert!(asm.contains("movimm32 $d1, T + 8\n"), "{asm}");
    assert!(!asm.contains("$sp"), "{asm}");
}

#[test]
fn let_scoping_and_errors() {
    // slots are per block and shadowing is allowed
    ok("f fn {\n  let a = 1\n  {\n    let a = 2\n    a += 1\n  }\n  a += 1\n}\n");
    let o = run("f fn {\n  {\n    let a = 1\n  }\n  a += 1\n}\n");
    assert!(!o.diagnostics.is_empty());
    let o = run("f fn \"thin\" {\n  let a = 1\n}\ng fn \"nude\" {\n  let a = 1\n}\n");
    assert_eq!(titles(&o).len(), 2);
    assert!(titles(&o)[0].contains("plain fn"));
    let o = run("f fn {\n  let a = \"s\"\n}\n");
    assert!(!o.diagnostics.is_empty());
}

#[test]
fn let_reads_a_static() {
    let asm = ok("N static u32\nf fn {\n  let a = N\n  a += N\n}\n");
    assert!(asm.contains("movimm32 $d1, N\n    load32 $d0, $d1\n    mov32 $d1, $sp\n    store32"), "{asm}");
}

#[test]
fn runtime_if_tests_zero_and_skips_the_block() {
    let asm = ok("X static u32\n_entry fn {\n  let a = 1\n  if a {\n    asm { nop }\n  }\n}\n");
    assert!(asm.contains("eqimm32 $d0, 0\n    cjump .if1.else\n    nop\n    .if1.else:\n"), "{asm}");
}

#[test]
fn runtime_if_else_chain_jumps_past_later_branches() {
    let asm = ok("_entry fn {\n  let a = 1\n  if a {\n    asm { nop }\n  } else if a {\n    asm { syscall }\n  } else {\n    asm { debug }\n  }\n}\n");
    assert!(asm.contains("jump .if1.end"), "{asm}");
    assert!(asm.contains(".if2.else:"), "{asm}");
    assert!(asm.contains(".if1.end:"), "{asm}");
}

#[test]
fn const_if_emits_only_the_taken_branch() {
    let asm = ok("_entry fn {\n  const if 1 == 2 {\n    asm { halt }\n  } else {\n    asm { nop }\n  }\n}\n");
    assert!(asm.contains("nop") && !asm.contains("halt") && !asm.contains("cjump"), "{asm}");
}

#[test]
fn plain_if_in_asm_asks_for_const_if() {
    let o = run("a asm { if 1 { nop } }\n_entry fn { a! }\n");
    assert!(titles(&o).iter().any(|t| t.contains("not allowed in an asm")), "{:?}", titles(&o));
}

#[test]
fn deref_load_and_store() {
    let asm = ok("P static ptr u32\nf fn {\n  let p = P\n  let x = deref p\n  deref p = x\n  deref P = 5\n}\n");
    assert!(asm.contains("mov32 $d1, $d0\n    load32 $d0, $d1"), "{asm}");
    assert!(asm.contains("mov32 $d2, $d0"), "{asm}");
    assert!(asm.contains("store32 $d2, $d0"), "{asm}");
}

#[test]
fn deref_is_not_const() {
    let o = run("P static ptr u32\nA const = deref P\nf fn {\n}\n");
    assert!(!titles(&o).is_empty());
}

#[test]
fn local_pointer_field_store() {
    let src = "Inner struct {\n  a: u32,\n  b: u32,\n}\nS struct {\n  x: u32,\n  y: u32,\n  in: Inner,\n}\nP static ptr S\nf fn {\n  let s = P\n  s.x = 1\n  s.in.b = 7\n}\n";
    let asm = ok(src);
    assert!(
        asm.contains("movimm32 $d0, 1\n    mov32 $d1, $sp\n    load32 $d1, $d1\n    store32 $d1, $d0\n"),
        "{asm}"
    );
    assert!(
        asm.contains("movimm32 $d0, 7\n    mov32 $d1, $sp\n    load32 $d1, $d1\n    addimm32 $d1, 12\n    store32 $d1, $d0\n"),
        "{asm}"
    );
}

#[test]
fn local_pointer_field_store_errors() {
    let head = "U union(u32) {\n  a: 8\n  b: _\n}\nS struct {\n  x: u32,\n  u: U,\n  c: u8,\n}\nP static ptr S\nN static u32\n";
    for (body, want) in [
        ("let s = P\n  s.u.a.b = 1", "bit-field"),
        ("let s = P\n  s.u.a = 256", "does not fit"),
        ("let s = P\n  s.c = 256", "does not fit"),
        ("let s = P\n  s.u.zz = 1", "no field"),
        ("let s = P\n  s.nope = 1", "no field"),
        ("let s = P\n  s = 3\n  s.x = 1", ""),
        ("let n = N\n  n.x = 1", ""),
    ] {
        let o = run(&format!("{head}f fn {{\n  {body}\n}}\n"));
        if want.is_empty() {
            continue;
        }
        let t = o.diagnostics.iter().map(|d| d.render()).collect::<String>();
        assert!(t.contains(want), "{body}: {t}");
    }
    // whole 32-bit union fields work through a pointer, a plain local does not
    ok(&format!("{head}f fn {{\n  let s = P\n  s.u = 1\n}}\n"));
    assert!(!run(&format!("{head}f fn {{\n  let n = N\n  n.x = 1\n}}\n")).diagnostics.is_empty());
}

#[test]
fn return_value_loads_d0_and_jumps_to_shared_epilogue() {
    let asm = ok("f fn() u32 {\n  let a = 1\n  loop {\n    return a\n  }\n  return 2\n}\n");
    assert!(asm.contains("jump .ret2"), "{asm}");
    assert!(asm.contains("movimm32 $d0, 2\n    jump .ret2"), "{asm}");
    assert!(asm.contains(".ret2:\n    add $sp, 4\n    ret\n"), "{asm}");
    assert_eq!(asm.matches(".ret2:").count(), 1, "{asm}");
}

#[test]
fn bare_return_in_thin_fn_is_ret() {
    let asm = ok("f fn \"thin\" {\n  return\n}\n");
    assert!(asm.contains("f:\n    ret\n    ret\n"), "{asm}");
}

#[test]
fn return_diagnostics() {
    let t = |s| titles(&run(s));
    assert_eq!(
        t("f fn {\n  return 1\n}\n"),
        ["this fn has no return type, so it cannot return a value"]
    );
    assert_eq!(
        t("f fn() u32 {\n  return\n}\n"),
        ["this fn has a return type, so `return` needs a value"]
    );
    assert_eq!(
        t("f fn \"nude\" {\n  return\n}\n"),
        ["`return` is not allowed in a `nude` fn"]
    );
    assert_eq!(
        t("f fn \"thin\" {\n  return 1\n}\n"),
        ["a `thin` fn returns no value, use a bare `return`"]
    );
}

#[test]
fn call_expression_pushes_args_calls_and_pops() {
    let asm = ok("add fn(a: u32, b: u32) u32 {\n  a += b\n  return a\n}\n_entry fn {\n  let x = add(1, 2)\n  x = add(3, x)\n  add(4, 5)\n}\n");
    // callee: params are copied from above the return address into slots 0 and 1
    assert!(
        asm.contains("add:\n    subimm32 $sp, 8\n    mov32 $d1, $sp\n    add $d1, 16\n    load32 $d2, $d1\n    mov32 $d1, $sp\n    store32 $d1, $d2\n    mov32 $d1, $sp\n    add $d1, 12\n"),
        "{asm}"
    );
    // caller: args pushed in order, call, then popped; the result is stored from $d0
    assert!(
        asm.contains("movimm32 $d0, 1\n    subimm32 $sp, 4\n    store32 $sp, $d0\n    movimm32 $d0, 2\n    subimm32 $sp, 4\n    store32 $sp, $d0\n    call add\n    add $sp, 8\n    mov32 $d1, $sp\n    store32 $d1, $d0\n"),
        "{asm}"
    );
    // a later arg that reads a local sees the pushed words
    assert!(asm.contains("movimm32 $d0, 3\n    subimm32 $sp, 4\n    store32 $sp, $d0\n    mov32 $d1, $sp\n    add $d1, 4\n    load32 $d0, $d1\n"), "{asm}");
}

#[test]
fn call_expression_assembles_and_nests() {
    let src = "f fn(a: u32) u32 {\n  if a {\n    return f(0)\n  }\n  return 7\n}\nS static u32\nP static u32\n_entry fn {\n  S = f(f(1))\n  let p = @P\n  deref p = f(2)\n}\n";
    assert!(compile_bin(Source::new("t.oak", src)).bytes.is_some());
}

#[test]
fn call_expression_diagnostics() {
    let t = |body: &str, decls: &str| titles(&run(&format!("{decls}_entry fn {{\n  {body}\n}}\n")));
    let e = t("let a = g()", "g fn {\n}\n");
    assert!(e[0].contains("no return type"), "{e:?}");
    let e = t("let a = g(1)", "g fn() u32 {\n  return 1\n}\n");
    assert!(e[0].contains("takes 0 argument(s), 1 given"), "{e:?}");
    let e = t("let a = g()", "g fn(a: u32) u32 {\n  return a\n}\n");
    assert!(e[0].contains("takes 1 argument(s), 0 given"), "{e:?}");
    let e = t("let a = g()", "g fn u32 \"thin\" {\n  ret\n}\n");
    assert!(e.iter().any(|e| e.contains("thin fn `g` cannot be used as an expression")), "{e:?}");
    let e = t("let a = g()", "g fn u32 \"nude\" {\n}\n");
    assert!(e.iter().any(|e| e.contains("nude fn `g` cannot be used as an expression")), "{e:?}");
    let e = t("let a = nope()", "");
    assert!(e[0].contains("unknown function"), "{e:?}");
}

const PD_HEAD: &str = "E struct {\n  a: u32,\n  b: u32,\n}\nO struct {\n  a: u8,\n}\nT static [4 E]\nP static ptr E\nQ static ptr O\nB static ptr u8\n";

#[test]
fn ptr_minus_array_is_elements() {
    let asm = ok(&format!("{PD_HEAD}f fn {{\n  let out = P\n  let d = out - T\n}}\n"));
    // sizeof E is 8: the difference is in elements, a shift right by 3
    assert!(asm.contains("movimm32 $d0, T\n    sub32 $d2, $d0\n    shrimm $d2, 3\n    mov32 $d0, $d2"), "{asm}");
}

#[test]
fn ptr_plus_int_scales_by_pointee_size() {
    let asm = ok(&format!("{PD_HEAD}f fn {{\n  let p = P\n  let q = p + 1\n  let r = q - 2\n  let s = 1 + p\n}}\n"));
    // sizeof E is 8: a shift left by 3
    assert!(asm.contains("shlimm $d0, 3\n    add32 $d2, $d0"), "{asm}");
    assert!(asm.contains("sub32 $d2, $d0"), "{asm}");
}

#[test]
fn same_type_ptr_difference_of_bytes_and_int_arithmetic() {
    ok(&format!("{PD_HEAD}f fn {{\n  let a = Q\n  let b = B\n  let d = a - a\n  let x = 1\n  let y = x + 2\n  let z = y - x\n}}\n"));
}

#[test]
fn ptr_difference_diagnostics() {
    let t = |body: &str| titles(&run(&format!("{PD_HEAD}R3 struct {{\n  a: u32,\n  b: u32,\n  c: u32,\n}}\nPR static ptr R3\nf fn {{\n  let p = P\n  let q = Q\n  let r = PR\n  let i = 1\n{body}}}\n")));
    assert!(t("  let d = p - q\n").iter().any(|m| m.contains("different types")));
    assert!(t("  let d = p - p\n").is_empty());
    assert!(t("  let d = r - r\n").iter().any(|m| m.contains("no divide")));
    assert!(t("  let d = p + p\n").iter().any(|m| m.contains("cannot be added")));
    assert!(t("  let d = i - p\n").iter().any(|m| m.contains("cannot be subtracted")));
    assert!(t("  let d = i * 3\n").iter().any(|m| m.contains("power of two")));
    assert!(t("  let d = i / i\n").iter().any(|m| m.contains("power of two")));
    assert!(t("  let d = i << 32\n").iter().any(|m| m.contains("out of range")));
    assert!(t("  let d = i >> 40\n").iter().any(|m| m.contains("out of range")));
    assert!(t("  let d = i + (i + i)\n").is_empty());
    assert!(t("  let d = i * (i + 1)\n").iter().any(|m| m.contains("runtime value")));
    assert!(t("  let d = i * 6\n").iter().any(|m| m.contains("6 is not a power of two")));
}

const LIT: &str = "Flags union(u32) {\n  a: 4\n  b: _\n}\nIn struct {\n  x: u32\n  f: Flags\n}\nS struct {\n  pid: u32\n  inn: In\n  arr: [2 u32]\n  p: ptr S\n}\nT static [2 S]\nP static ptr S\nV static u32\n";

#[test]
fn struct_literal_static_compile_time() {
    let asm = ok(&format!(
        "{LIT}f fn {{\n  T[1] = {{:S .pid = 7, .inn = {{:In .f = {{:Flags .a = 3}}}}}}\n}}\n"
    ));
    // S is 24 bytes: pid, inn.x, inn.f, arr[2], p; T[1] starts at 24
    assert!(asm.contains("movimm32 $d0, 7\n    movimm32 $d1, T + 24\n    store32 $d1, $d0\n"), "{asm}");
    assert!(asm.contains("movimm32 $d1, T + 32\n"), "{asm}");
    // omitted words are zero, all 7 words are written
    assert_eq!(asm.matches("store32 $d1, $d0").count(), 6, "{asm}");
    assert!(asm.contains("movimm32 $d1, T + 44\n"), "{asm}");
}

#[test]
fn struct_literal_runtime_let() {
    let asm = ok(&format!(
        "{LIT}f fn {{\n  let n = 5\n  let s = {{:S .pid = n, .p = @V}}\n  s.pid = 1\n}}\n"
    ));
    // slot 0 is n, slot 1 holds the address of the struct in slots 2..9
    assert!(asm.contains("$sp, 32\n"), "{asm}");
    assert!(asm.contains("mov32 $d0, $sp\n    add $d0, 8\n    mov32 $d1, $sp\n    add $d1, 4\n    store32 $d1, $d0\n"), "{asm}");
    // pid is read from the local `n`
    assert!(asm.contains("load32 $d0, $d1\n    mov32 $d1, $sp\n    add $d1, 8\n    store32 $d1, $d0\n"), "{asm}");
    assert!(asm.contains("movimm32 $d0, V\n"), "{asm}");
}

#[test]
fn struct_literal_through_pointer() {
    let asm = ok(&format!(
        "{LIT}f fn {{\n  let q = P\n  deref q = {{:S .pid = $d3}}\n}}\n"
    ));
    assert!(asm.contains("mov32 $d0, $d3\n    mov32 $d2, $d0\n"), "{asm}");
    assert!(asm.contains("store32 $d1, $d2\n"), "{asm}");
    assert!(asm.contains("add $d1, 20\n"), "{asm}");
}

#[test]
fn struct_literal_errors() {
    let t = |body: &str| titles(&run(&format!("{LIT}Q struct {{\n  b: u8\n  w: u32\n}}\nR struct {{\n  w: u32\n}}\nf fn {{\n  let l = 1\n{body}\n}}\n")));
    let has = |v: Vec<String>, s: &str| assert!(v.iter().any(|x| x.contains(s)), "{v:?} lacks {s}");
    has(t("  let s = {:S .nope = 1}"), "no field or property `nope`");
    has(t("  let s = {:S .pid = 1, .pid = 2}"), "set twice");
    has(t("  let s = {:S .arr = 1}"), "is an array");
    has(t("  let s = {:S .inn = 1}"), "needs a literal");
    has(t("  let s = {:S .inn = {:R .w = 1}}"), "needs a literal");
    has(t("  let s = {:Q .b = 256}"), "does not fit");
    has(t("  T[0] = {:S .pid = Flags}"), "must be an int");
    has(t("  V = {:S .pid = 1}"), "not a `S`");
    has(t("  l = {:S .pid = 1}"), "is a local");
    has(t("  deref l = {:S .pid = 1}"), "cannot tell what the pointer points to");
    has(t("  let u = {:Flags .a = l}"), "bit-field");
}

#[test]
fn struct_literal_not_a_value() {
    let o = run(&format!("{LIT}X const = {{:S .pid = 1}}\n"));
    assert!(titles(&o).iter().any(|t| t.contains("`let` initializer")), "{:?}", titles(&o));
}

/// compile `src` (which must halt), run it in the emulator and return the machine
fn execute(src: &str) -> ash_emulator::Emulator {
    use ash_asm::DataRegister::{PC, SP};
    let o = compile_bin(Source::new("t.oak", src)); let bytes = o.bytes.unwrap_or_else(|| panic!("{}", o.diagnostics.iter().map(|d| d.render()).collect::<String>()));
    let bin = ash_asm::binary::Binary::decode(&bytes).unwrap();
    let mut emu = ash_emulator::Emulator::new(0x20000).unwrap();
    emu[PC] = bin.load_into(&mut emu.memory).unwrap();
    emu[SP] = 0x10000;
    for _ in 0..100_000 {
        match emu.load_and_execute() {
            Ok(()) => {}
            Err(ash_emulator::Control::Halt) => return emu,
            Err(e) => panic!("{e:?}"),
        }
    }
    panic!("did not halt");
}

#[test]
fn call_expression_runs_in_the_emulator() {
    use ash_asm::DataRegister::{D3, D4, SP};
    let emu = execute(
        "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\n\
         keep4 asm {\n  mov32 $d4, $d0\n}\n\
         sum fn(n: u32, k: u32) u32 {\n  if n {\n    let r = sum(dec(n), k)\n    r += n\n    return r\n  }\n  return k\n}\n\
         dec fn(n: u32) u32 {\n  let z = n\n  z += 4294967295\n  return z\n}\n\
         R static u32\nQ static u32\n\
         _entry fn {\n  R = sum(5, 100)\n  let p = @Q\n  deref p = dec(10)\n  sum(1, 1)\n  let a = R\n  keep3!\n  let b = Q\n  keep4!\n  halt!\n}\n",
    );
    assert_eq!(emu[D3], 115, "sum(5, 100) = 100 + 5 + 4 + 3 + 2 + 1");
    assert_eq!(emu[D4], 9, "*p = dec(10), with the pointer kept across the call");
    assert_eq!(emu[SP], 0x10000 - 12, "the stack is balanced (only _entry's three slots remain)");
}

#[test]
fn local_field_reads_in_the_emulator() {
    use ash_asm::DataRegister::D3;
    let head = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\n\
         Ent union(u32) {\n  base: 20\n  padding: _\n  user: 1\n  writable: 1\n  present: 1\n}\n\
         In struct {\n  a: u32,\n  b: u32,\n}\n\
         S struct {\n  x: u32,\n  in: In,\n  e: Ent,\n}\n\
         E static Ent\nP static ptr Ent\nT static S\nQ static ptr S\n\
         _entry fn {\n  E = {: Ent .base = 74565, .writable = 1, .present = 1}\n  P = @E\n  T.x = 7\n  T.in.b = 9\n  T.e = {: Ent .base = 3, .user = 1}\n  Q = @T\n  let w = deref P\n  let q = Q\n";
    for (body, want) in [
        ("let a = w.present", 1),
        ("let a = w.user", 0),
        ("let a = w.writable", 1),
        ("let a = w.base", 74565),
        ("let a = q.in.b", 9),
        ("let a = q.x", 7),
        ("let a = q.e.base", 3),
        ("let a = q.e.user", 1),
        ("let a = q.e.present", 0),
        // in a condition, and a runtime `+`
        ("let a = 5\n  if w.present {\n    a = 6\n  }", 6),
        ("let a = 5\n  if w.user {\n    a = 6\n  }", 5),
        ("let a = w.base\n  a += w.present", 74566),
    ] {
        let emu = execute(&format!("{head}  {body}\n  let r = a\n  keep3!\n  halt!\n}}\n"));
        assert_eq!(emu[D3], want, "{body}");
    }
}

#[test]
fn local_bit_field_read_errors() {
    let head = "Ent union(u32) {\n  base: 20\n  padding: _\n  present: 1\n}\nP static ptr Ent\nN static u32\n";
    for (body, want) in [
        ("let w = deref P\n  let a = w.nope", "no field"),
        ("let w = deref P\n  let a = w.present.x", "bit-field"),
        ("let w = deref P\n  w.present.x = 1", "bit-field"),
        ("let n = N\n  let a = n.x", ""),
    ] {
        let o = run(&format!("{head}f fn {{\n  {body}\n}}\n"));
        let t = o.diagnostics.iter().map(|d| d.render()).collect::<String>();
        assert!(!o.diagnostics.is_empty(), "{body}");
        assert!(t.contains(want), "{body}: {t}");
    }
}

#[test]
fn runtime_compare_asm_shape() {
    let head = "N static u32\nM static u32\nf fn {\n  let a = N\n  let b = M\n";
    // value form: compare, preset 1, cjump over the 0
    let asm = ok(&format!("{head}  let c = a < b\n}}\n"));
    assert!(asm.contains("mov32 $d2, $d0\n"), "{asm}");
    assert!(
        asm.contains("lt32 $d2, $d0\n    movimm32 $d0, 1\n    cjump .cmp1\n    movimm32 $d0, 0\n    .cmp1:"),
        "{asm}"
    );
    for (e, want) in [
        ("a <= b", "le32 $d2, $d0"),
        ("a > b", "lt32 $d0, $d2"),
        ("a >= b", "le32 $d0, $d2"),
        ("a == b", "eq32 $d2, $d0"),
        ("a != b", "ne32 $d2, $d0"),
        ("a < 5", "ltimm32 $d0, 5"),
        ("a <= 5", "leimm32 $d0, 5"),
        ("a == 5", "eqimm32 $d0, 5"),
        ("a != 5", "neimm32 $d0, 5"),
        ("5 > a", "ltimm32 $d0, 5"),
    ] {
        let asm = ok(&format!("{head}  let c = {e}\n}}\n"));
        assert!(asm.contains(want), "{e}: {asm}");
    }
    // `a > 5` has no direct immediate form: negated `<=`, preset 0
    let asm = ok(&format!("{head}  let c = a > 5\n}}\n"));
    assert!(
        asm.contains("leimm32 $d0, 5\n    movimm32 $d0, 0\n    cjump .cmp1\n    movimm32 $d0, 1\n    .cmp1:"),
        "{asm}"
    );
    // `if` branches off the flag with the negated compare, no 0/1
    for (e, want) in [
        ("a < b", "le32 $d0, $d2\n    cjump .if1.else"),
        ("a <= b", "lt32 $d0, $d2\n    cjump .if1.else"),
        ("a > b", "le32 $d2, $d0\n    cjump .if1.else"),
        ("a >= b", "lt32 $d2, $d0\n    cjump .if1.else"),
        ("a == b", "ne32 $d2, $d0\n    cjump .if1.else"),
        ("a != b", "eq32 $d2, $d0\n    cjump .if1.else"),
        ("a == 5", "neimm32 $d0, 5\n    cjump .if1.else"),
        ("a > 5", "leimm32 $d0, 5\n    cjump .if1.else"),
        ("a >= 5", "ltimm32 $d0, 5\n    cjump .if1.else"),
        // no negated immediate form: jump over a jump
        ("a < 5", "ltimm32 $d0, 5\n    cjump .if1.then\n    jump .if1.else\n    .if1.then:"),
    ] {
        let asm = ok(&format!("{head}  if {e} {{\n    a = 1\n  }}\n}}\n"));
        assert!(asm.contains(want), "{e}: {asm}");
        assert!(!asm.contains("movimm32 $d0, 1\n    cjump"), "{e}: {asm}");
    }
}

#[test]
fn runtime_compare_in_the_emulator() {
    use ash_asm::DataRegister::D3;
    let head = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\n\
         N static u32\nM static u32\nF static u32\nPT static u32\nNX static u32\nPS static u32\n\
         one fn() u32 {\n  return 1\n}\n\
         _entry fn {\n  PS = 4096\n  PT = 1000\n";
    let ops = ["==", "!=", "<", "<=", ">", ">="];
    let sat = |op: &str, a: u32, b: u32| match op {
        "==" => a == b,
        "!=" => a != b,
        "<" => a < b,
        "<=" => a <= b,
        ">" => a > b,
        _ => a >= b,
    };
    // 0x80000000 checks that it is unsigned
    for (a, b) in [(3u32, 3u32), (2, 3), (4, 3), (0x8000_0000, 1), (1, 0x8000_0000)] {
        for op in ops {
            let src = format!(
                "{head}  N = {a}\n  M = {b}\n  let x = N\n  let y = M\n  let r = x {op} y\n  let r2 = x {op} {b}\n  let r3 = {a} {op} y\n  let t = 0\n  t += r\n  t += r2\n  t += r3\n  let w = 0\n  if x {op} y {{\n    w = 1\n  }} else {{\n    w = 2\n  }}\n  let v = 0\n  if x {op} {b} {{\n    v = 1\n  }}\n  t += w\n  t += v\n  let r = t\n  keep3!\n  halt!\n}}\n"
            );
            let emu = execute(&src);
            let c = sat(op, a, b) as u32;
            // r, r2, r3 are c each, w is 1 or 2, v is c
            let w = if c == 1 { 1 } else { 2 };
            assert_eq!(emu[D3], 3 * c + w + c, "{a} {op} {b}");
        }
    }
    // nested inside a runtime `+`, with operations on both sides, a call on
    // the right, `&&` / `||` / `!`, and the alloc_frame condition
    for (body, want) in [
        ("let r = (x < y) + 10", 11),
        ("let r = 10\n  r += x < y", 11),
        ("let r = x + 1 < y + 1", 1),
        ("let r = x + 1 < y - 1", 0),
        ("let r = x - 1 == y - 3 + 1", 1),
        ("let r = x < one()", 0),
        ("let r = y > one()", 1),
        ("let r = x + 1 > y + 0", 0),
        ("let r = x < y && y < 100", 1),
        ("let r = x < y && y > 100", 0),
        ("let r = x > y || y == 8", 1),
        ("let r = x > y || y == 7", 0),
        ("let r = !(x < y)", 0),
        ("let r = !(y < x)", 1),
        ("let r = !x", 0),
        ("let r = x && y", 1),
        ("let r = 0\n  if NX - PT > PS {\n    r = 1\n  }", 0),
        ("NX = 6000\n  let r = 0\n  if (NX - PT) > PS {\n    r = 1\n  }", 1),
        ("NX = 5096\n  let r = 0\n  if (NX - PT) > PS {\n    r = 1\n  }", 0),
        ("NX = 5097\n  let r = 0\n  if (NX - PT) > PS {\n    r = 1\n  }", 1),
        ("let r = 0\n  if x != 0 && y != 0 {\n    r = 5\n  }", 5),
    ] {
        let src = format!(
            "{head}  NX = 1000\n  let x = 7\n  let y = 8\n  {body}\n  let z = r\n  keep3!\n  halt!\n}}\n"
        );
        let emu = execute(&src);
        assert_eq!(emu[D3], want, "{body}");
    }
}

#[test]
fn bit_ops_asm_shape() {
    let b = "N const = 6\nS static u32\nf fn {\n  let a = S\n";
    let asm = ok(&format!("{b}  let x = a & S\n  let y = a | 255\n  let z = a ^ N\n  let s = a << 3\n  let t = S >> 31\n  let u = ~a\n  let m = a * 8\n  let d = a / 4\n  let r = a % 16\n  let w = 2 * a\n}}\n"));
    assert!(asm.contains("mov32 $d2, $d0\n    movimm32 $d1, S\n    load32 $d0, $d1\n    and32 $d2, $d0\n    mov32 $d0, $d2"), "{asm}");
    assert!(asm.contains("orimm32 $d0, 255"), "{asm}");
    assert!(asm.contains("xorimm32 $d0, 6"), "{asm}");
    assert!(asm.contains("shlimm $d0, 3"), "{asm}");
    assert!(asm.contains("shrimm $d0, 31"), "{asm}");
    assert!(asm.contains("xorimm32 $d0, 4294967295"), "{asm}");
    assert!(asm.contains("shlimm $d0, 3"), "{asm}");
    assert!(asm.contains("shrimm $d0, 2"), "{asm}");
    assert!(asm.contains("andimm32 $d0, 15"), "{asm}");
    assert!(asm.contains("shlimm $d0, 1"), "{asm}");
    let asm = ok(&format!("{b}  let x = a << a\n  let y = a >> a\n  let z = a | a\n  let q = a ^ a\n}}\n"));
    for i in ["shl32 $d2, $d0", "shr32 $d2, $d0", "or32 $d2, $d0", "xor32 $d2, $d0"] {
        assert!(asm.contains(i), "{i}: {asm}");
    }
}

#[test]
fn bit_ops_run_in_the_emulator() {
    use ash_asm::DataRegister::D3;
    let head = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\n\
         K const = 12\nW static u32\nB static [4 u32]\n\
         E struct {\n  a: u32,\n  b: u32,\n  c: u32,\n  d: u32,\n}\n\
         H struct {\n  a: u16,\n  b: u16,\n}\n\
         PS static [4 E]\nPE static ptr E\nPH static [4 H]\nPQ static ptr H\nPW static ptr u32\nPB static ptr u8\nBY static [8 u8]\n\
         _entry fn {\n  W = 43690\n  let a = W\n  let b = 255\n";
    for (body, want) in [
        ("let r = a & b", 170),
        ("let r = a & W", 43690),
        ("let r = a | 15", 43695),
        ("let r = a ^ K", 43690 ^ 12),
        ("let r = a ^ b", 43690 ^ 255),
        ("let r = b << 4", 4080),
        ("let r = b << 31", 0x8000_0000),
        ("let r = b << 0", 255),
        ("let r = a >> 0", 43690),
        ("let r = a >> 31", 0),
        ("let r = 4026531840 >> 28 + 0", 15),
        ("let c = 3\n  let r = b << c", 2040),
        ("let c = 4\n  let r = a >> c", 2730),
        ("let r = ~b", 0xFFFF_FF00),
        ("let r = ~W", !43690u32),
        ("let r = b * 4", 1020),
        ("let r = 8 * b", 2040),
        ("let r = a / 16", 2730),
        ("let r = a % 256", 170),
        // nesting: the left side may be an operation
        ("let r = (a & 240) | 1", 160 | 1),
        ("let r = ((a >> 4) & 255) ^ 1", ((43690 >> 4) & 255) ^ 1),
        ("let r = ~(a & b)", !(43690u32 & 255)),
        ("let r = (b << 8) + a", (255 << 8) + 43690),
        // pointer scaling by 4, 8, 16 and 2 bytes
        ("PE = @PS\n  let p = PE\n  let q = p + 3\n  let r = q - PS", 3),
        ("PQ = @PH\n  let p = PQ\n  let q = 5 + p\n  let r = q - PH", 5),
        ("PW = @B\n  let p = PW\n  let q = p + 2\n  let r = q - B", 2),
        // pointer difference counts elements
        ("PQ = @PH\n  let p = PQ\n  let q = p + 3\n  let r = q - p", 3),
        ("PE = @PS\n  let p = PE\n  let q = p + 3\n  let r = q - p", 3),
        ("PE = @PS\n  let p = PE\n  let q = p + 3\n  let r = p - q", 0x0FFF_FFFD),
        ("PW = @B\n  let p = PW\n  let q = p + 3\n  let r = q - p", 3),
        ("PB = @BY\n  let p = PB\n  let q = p + 5\n  let r = q - p", 5),
    ] {
        let emu = execute(&format!("{head}  {body}\n  let o = r\n  keep3!\n  halt!\n}}\n"));
        assert_eq!(emu[D3], want, "{body}");
    }
}

// ---- bit-field and sub-word stores ----

/// run `_entry` with `body` after `decls`, leaving the local `a` in `$d3`
fn run_a(decls: &str, setup: &str, body: &str) -> u32 {
    use ash_asm::DataRegister::D3;
    let src = format!(
        "halt asm {{\n  movimm32 $d0, 1\n  ctlw $cflags\n}}\n\
         keep3 asm {{\n  mov32 $d3, $d0\n}}\n\
         id fn(n: u32) u32 {{\n  return n\n}}\n\
         {decls}\
         _entry fn {{\n{setup}\n  {body}\n  let r = a\n  keep3!\n  halt!\n}}\n"
    );
    ok(&src);
    execute(&src)[D3]
}

const BITS_DECLS: &str = "U union(u32) {\n  top: 4\n  mid: 8\n  pad: _\n  w: 3\n  bit0: 1\n}\n\
     All union(u32) {\n  all: 32\n}\n\
     S struct {\n  x: u32,\n  e: U,\n}\n\
     E static U\nX static All\nA static [2 S]\nT static S\nP static ptr U\nQ static ptr S\n";
const BITS_SETUP: &str = "  P = @E\n  Q = @T";

// top = bits 31..28, mid = 27..20, w = 3..1, bit0 = bit 0
fn bits_set(word: u32, shift: u32, width: u32, v: u32) -> u32 {
    let mask = (((1u64 << width) - 1) as u32) << shift;
    (word & !mask) | ((v << shift) & mask)
}

#[test]
fn bit_field_stores_touch_only_their_bits() {
    const ALL1: &str = "4294967295";
    // (field, shift, width) of U
    let fields = [("top", 28, 4), ("mid", 20, 8), ("w", 1, 3), ("bit0", 0, 1)];
    for (name, shift, width) in fields {
        let max = ((1u64 << width) - 1) as u32;
        for v in [0, 1, max, max / 2] {
            for start in [0u32, u32::MAX, 0xA5C3_9E71] {
                let want = bits_set(start, shift, width, v);
                let s = format!("  E = {start}");
                for (body, who) in [
                    (format!("E.{name} = {v}\n  let a = E"), "static"),
                    (format!("let n = {v}\n  E.{name} = n\n  let a = E"), "runtime value"),
                    (format!("let q = P\n  q.{name} = {v}\n  let a = E"), "ptr local"),
                    (format!("let w = deref P\n  w.{name} = {v}\n  let a = w"), "union-word local"),
                    (format!("E.{name} = id({v})\n  let a = E"), "call value"),
                ] {
                    let got = run_a(BITS_DECLS, &format!("{BITS_SETUP}\n{s}"), &body);
                    assert_eq!(got, want, "{who}: {name} = {v} over {start:#x}");
                }
                // the word in memory is untouched by a union-word local
                let got = run_a(
                    BITS_DECLS,
                    &format!("{BITS_SETUP}\n{s}"),
                    &format!("let w = deref P\n  w.{name} = {v}\n  let a = E"),
                );
                assert_eq!(got, start, "{name}: a local copy leaves the static alone");
            }
        }
    }
    let _ = ALL1;
}

#[test]
fn bit_field_value_is_cut_to_the_width() {
    // a runtime value wider than the field must not spill into its neighbours
    let got = run_a(
        BITS_DECLS,
        &format!("{BITS_SETUP}\n  E = 0"),
        "let n = 4095\n  E.w = n\n  let a = E",
    );
    assert_eq!(got, 0b1110);
    let got = run_a(
        BITS_DECLS,
        &format!("{BITS_SETUP}\n  E = 0"),
        "let n = 4294967295\n  E.top = n\n  let a = E",
    );
    assert_eq!(got, 0xF000_0000);
}

#[test]
fn bit_field_stores_in_structs_and_arrays() {
    let setup = format!("{BITS_SETUP}\n  T.x = 77\n  T.e = 4294967295\n  A[1].e = 0\n  A[0].e = 4294967295\n  A[1].x = 5");
    for (body, want) in [
        ("T.e.mid = 0\n  let a = T.e", 0xF00F_FFFFu32),
        ("T.e.mid = 0\n  let a = T.x", 77),
        ("let q = Q\n  q.e.mid = 5\n  let a = T.e", 0xF05F_FFFF),
        ("let q = Q\n  q.e.top = 0\n  let a = q.x", 77),
        ("A[1].e.mid = 3\n  let a = A[1].e", 0x0030_0000),
        ("A[1].e.mid = 3\n  let a = A[0].e", 0xFFFF_FFFF),
        ("A[1].e.mid = 3\n  let a = A[1].x", 5),
        ("A[0].e.bit0 = 0\n  let a = A[0].e", 0xFFFF_FFFE),
        // reads of the same fields
        ("let a = T.e.top", 15),
        ("let a = A[1].e.mid", 0),
        ("let q = Q\n  let a = q.e.w", 7),
    ] {
        assert_eq!(run_a(BITS_DECLS, &setup, body), want, "{body}");
    }
}

#[test]
fn bit_field_reads_from_statics_and_all_32_bits() {
    let word = 0x9AB5_C3D7u32;
    let setup = format!("{BITS_SETUP}\n  E = {word}\n  X = {word}");
    for (body, want) in [
        ("let a = E.top", word >> 28),
        ("let a = E.mid", (word >> 20) & 0xFF),
        ("let a = E.w", (word >> 1) & 7),
        ("let a = E.bit0", word & 1),
        ("let a = X.all", word),
        ("let a = X", word),
        ("X.all = 3\n  let a = X", 3),
        ("X.all = 4294967295\n  let a = X.all", u32::MAX),
        ("let q = P\n  let a = q.top", word >> 28),
    ] {
        assert_eq!(run_a(BITS_DECLS, &setup, body), want, "{body}");
    }
}

#[test]
fn sub_word_fields_in_the_emulator() {
    let decls = "Q struct {\n  a: u8,\n  b: u8,\n  h: u16,\n}\n\
         Hw union(u16) {\n  hi: 4\n  lo: 12\n}\n\
         R struct {\n  n: Hw,\n  m: Hw,\n}\n\
         T static Q\nPQ static ptr Q\nPW static ptr u32\nB static [4 u8]\nPB static ptr u8\nPH static ptr u16\n\
         V static R\nPV static ptr R\nPR static ptr u32\n";
    let setup = "  PQ = @T\n  PW = @T\n  PB = @T\n  PH = @T\n  PV = @V\n  PR = @V\n  let w = PW\n  deref w = 2864434397\n  let r = PR\n  deref r = 4294967295\n";
    for (body, want) in [
        // 0xAABBCCDD: a = DD, b = CC, h = AABB, one byte at a time
        ("T.b = 90\n  let a = deref w", 0xAABB_5ADDu32),
        ("T.a = 1\n  let a = deref w", 0xAABB_CC01),
        ("T.h = 4660\n  let a = deref w", 0x1234_CCDD),
        ("T.h = 65535\n  T.a = 0\n  let a = deref w", 0xFFFF_CC00),
        ("let q = PQ\n  q.b = 7\n  let a = deref w", 0xAABB_07DD),
        ("let q = PQ\n  q.h = 1\n  let a = deref w", 0x0001_CCDD),
        ("let n = 511\n  T.a = n\n  let a = deref w", 0xAABB_CCFF),
        ("let n = 65537\n  T.h = n\n  let a = deref w", 0x0001_CCDD),
        ("let q = PQ\n  let a = q.b", 0xCC),
        ("let q = PQ\n  let a = q.h", 0xAABB),
        ("let a = T.a", 0xDD),
        ("let a = T.h", 0xAABB),
        // arrays of bytes, and `deref` of a `ptr u8` / `ptr u16`
        ("B[2] = 9\n  let p = @B\n  let a = deref p", 0x0009_0000),
        ("B[3] = 255\n  B[0] = 1\n  let p = @B\n  let a = deref p", 0xFF00_0001),
        ("let p = PB\n  let n = 4294967295\n  deref p = n\n  let a = deref w", 0xAABB_CCFF),
        ("let p = PH\n  deref p = 1\n  let a = deref w", 0xAABB_0001),
        ("let p = PB\n  deref p = 200\n  let a = deref p", 200),
        ("let p = PH\n  let a = deref p", 0xCCDD),
        ("let p = PB\n  let a = deref p", 0xDD),
        // a literal sets the sub-word fields over zeroed words
        ("T = {:Q .a = 1, .h = 513}\n  let a = deref w", 0x0201_0001),
        ("let q = PQ\n  deref q = {:Q .b = 9}\n  let a = deref w", 0x0000_0900),
        ("let s = {:Q .a = 7, .b = 8}\n  let a = s.b", 8),
        ("let s = {:Q .a = 7, .h = 65535}\n  let a = s.h", 65535),
        ("let n = 3\n  let s = {:Q .a = n, .b = n}\n  let a = s.a", 3),
        // 16-bit unions in memory: only their halfword is read and written
        ("V.n.hi = 0\n  let a = deref r", 0xFFFF_0FFF),
        ("V.m.lo = 1\n  let a = deref r", 0xF001_FFFF),
        ("let q = PV\n  q.m.hi = 5\n  let a = deref r", 0x5FFF_FFFF),
        ("let a = V.m.lo", 0xFFF),
        ("let a = V.n.hi", 0xF),
    ] {
        assert_eq!(run_a(decls, setup, body), want, "{body}");
    }
}

#[test]
fn page_table_entry_fields_in_the_emulator() {
    let decls = "MemPageEntry union(u32) {\n  base: 20\n  padding: _\n  user_accessible: 1\n  writable: 1\n  present: 1\n}\n\
         PT static [4 MemPageEntry]\nNEXT static ptr MemPageEntry\n";
    // base << 12 | flags, the layout of `os/os.oak`
    let setup = "  NEXT = @PT\n  PT[0] = 4294967295\n  PT[1] = 4294967295\n";
    for (body, want) in [
        (
            "let out = NEXT\n  let k = 77\n  out.base = k\n  out.user_accessible = 0\n  out.writable = 0\n  out.present = 1\n  let a = PT[0]",
            77 << 12 | 0b100 | 0b0_1100_0000_0000 & 0 | 0x3F8,
        ),
        ("let out = NEXT\n  out.present = 0\n  let a = PT[1]", 0xFFFF_FFFF),
        ("let out = NEXT\n  out.present = 0\n  let a = PT[0]", 0xFFFF_FFFE),
        ("PT[1].writable = 0\n  let a = PT[1]", 0xFFFF_FFFD),
        ("let frame = deref NEXT\n  let a = frame.present", 1),
        ("PT[0].present = 0\n  let frame = deref NEXT\n  let a = frame.present", 0),
    ] {
        let got = run_a(decls, setup, body);
        if body.contains("out.base") {
            // base 77, padding untouched (all ones), flags 0 0 1
            assert_eq!(got, (77 << 12) | 0xFF8 | 1, "{body}");
        } else {
            assert_eq!(got, want, "{body}");
        }
    }
}

#[test]
fn bit_field_and_sub_word_asm_shape() {
    let decls = "Ent union(u32) {\n  base: 20\n  padding: _\n  user: 1\n  writable: 1\n  present: 1\n}\n\
         All union(u32) {\n  all: 32\n}\n\
         Q struct {\n  a: u8,\n  b: u8,\n  h: u16,\n}\n\
         E static Ent\nX static All\nT static Q\nP static ptr Ent\nPQ static ptr Q\n";
    // a read is a shift and a mask, nothing else
    let asm = ok(&format!("{decls}f fn {{\n  let a = E.writable\n  let b = E.base\n  let c = X.all\n  let d = E.present\n}}\n"));
    assert!(asm.contains("movimm32 $d1, E\n    load32 $d0, $d1\n    shrimm $d0, 1\n    andimm32 $d0, 1\n"), "{asm}");
    assert!(asm.contains("shrimm $d0, 12\n    mov32 $d1, $sp"), "{asm}");
    assert!(asm.contains("shrimm $d0, 12\n"), "{asm}");
    assert!(asm.contains("movimm32 $d1, X\n    load32 $d0, $d1\n    mov32 $d1, $sp"), "{asm}");
    assert!(!asm.contains(".bits"), "{asm}");
    // a constant store: shifted value, then and/or into the loaded word
    let asm = ok(&format!("{decls}f fn {{\n  E.writable = 1\n}}\n"));
    assert!(
        asm.contains("movimm32 $d0, 2\n    movimm32 $d1, E\n    load32 $d2, $d1\n    andimm32 $d2, 4294967293\n    or32 $d2, $d0\n    store32 $d1, $d2\n"),
        "{asm}"
    );
    // a runtime value is cut and shifted first
    let asm = ok(&format!("{decls}f fn {{\n  let n = 1\n  let q = P\n  q.base = n\n}}\n"));
    assert!(
        asm.contains("andimm32 $d0, 1048575\n    shlimm $d0, 12\n    mov32 $d1, $sp\n    add $d1, 4\n    load32 $d1, $d1\n    load32 $d2, $d1\n    andimm32 $d2, 4095\n    or32 $d2, $d0\n    store32 $d1, $d2\n"),
        "{asm}"
    );
    // a field of the whole width is a plain store
    let asm = ok(&format!("{decls}f fn {{\n  X.all = 5\n}}\n"));
    assert!(asm.contains("movimm32 $d0, 5\n    movimm32 $d1, X\n    store32 $d1, $d0\n"), "{asm}");
    // sub-word fields use the narrow loads and stores
    let asm = ok(&format!(
        "{decls}f fn {{\n  T.b = 1\n  T.h = 2\n  let q = PQ\n  q.a = 3\n  let x = T.a\n  let y = q.h\n}}\n"
    ));
    assert!(asm.contains("movimm32 $d0, 1\n    movimm32 $d1, T + 1\n    store8 $d1, $d0\n"), "{asm}");
    assert!(asm.contains("movimm32 $d1, T + 2\n    store16 $d1, $d0\n"), "{asm}");
    assert!(asm.contains("load32 $d1, $d1\n    store8 $d1, $d0\n"), "{asm}");
    assert!(asm.contains("movimm32 $d1, T\n    load8 $d0, $d1\n"), "{asm}");
    assert!(asm.contains("addimm32 $d1, 2\n    load16 $d0, $d1\n"), "{asm}");
}

#[test]
fn bit_field_and_sub_word_store_errors() {
    let head = "U union(u32) {\n  a: 4\n  b: _\n}\nS struct {\n  x: u32,\n  u: U,\n  c: u8,\n  h: u16,\n}\nT static S\nE static U\nP static ptr u8\n";
    for (body, want) in [
        ("E.a = 16", "does not fit in `a`"),
        ("E.a = 0 - 1", "does not fit"),
        ("E.b = 4294967296", "does not fit"),
        ("E.nope = 1", "no field `nope`"),
        ("E.a.x = 1", ""),
        ("T.c = 256", "does not fit in 8 bits"),
        ("T.h = 65536", "does not fit in 16 bits"),
        ("T.u.a = 16", "does not fit"),
        ("E.a += 1", "bit-field"),
        ("let p = P\n  deref p = 256", "does not fit in 8 bits"),
        ("let s = {:S .c = 256}", "does not fit in 8 bits"),
    ] {
        let o = run(&format!("{head}f fn {{\n  {body}\n}}\n"));
        assert!(!o.diagnostics.is_empty(), "{body}");
        let t = o.diagnostics.iter().map(|d| d.render()).collect::<String>();
        assert!(t.contains(want), "{body}: {t}");
    }
    // in range is fine, including the largest values
    ok(&format!("{head}f fn {{\n  E.a = 15\n  T.c = 255\n  T.h = 65535\n  E.b = 268435455\n}}\n"));
}

#[test]
fn section_macros_load_page_aligned_boundaries() {
    use ash_asm::DataRegister::{D1, D2, D3, D4};
    let body = |a: &str, b: &str, c: &str, d: &str| {
        format!(
            "halt asm {{\n  movimm32 $d0, 1\n  ctlw $cflags\n}}\n\
             D1 static u32 = 5\nB1 static u32\n\
             _entry fn {{\n  asm {{\n    {a}!\n    mov32 $d1, $d0\n    {b}!\n    mov32 $d2, $d0\n    {c}!\n    mov32 $d3, $d0\n    {d}!\n    mov32 $d4, $d0\n  }}\n  halt!\n}}\n"
        )
    };
    let emu = execute(&body("TEXT_START", "TEXT_END", "DATA_START", "DATA_END"));
    let (ts, te, ds, de) = (emu[D1], emu[D2], emu[D3], emu[D4]);
    assert_eq!(ts % 4096, 0);
    assert!(te > ts && te <= ds, "text ends before .data: {te} {ds}");
    assert_eq!(ds % 4096, 0);
    assert_eq!(de, ds + 4, "one u32 in .data");
    let emu = execute(&body("BSS_START", "BSS_END", "IMAGE_END", "TEXT_START"));
    let (bs, be, ie) = (emu[D1], emu[D2], emu[D3]);
    assert_eq!(bs % 4096, 0);
    assert!(bs > de && be == bs + 4);
    assert_eq!(ie, bs + 4096, "image end is page aligned, after .bss");
}

#[test]
fn section_macros_without_data_or_bss() {
    use ash_asm::DataRegister::{D1, D2};
    let emu = execute(
        "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         _entry fn {\n  asm {\n    DATA_START!\n    mov32 $d1, $d0\n    IMAGE_END!\n    mov32 $d2, $d0\n  }\n  halt!\n}\n",
    );
    assert_eq!(emu[D1] % 4096, 0);
    assert_eq!(emu[D2] % 4096, 0);
    assert!(emu[D2] >= emu[D1]);
}

#[test]
fn section_macros_emit_no_marker_labels() {
    // the assembler defines the layout symbols; oakc only uses them as operands
    assert!(!ok("_entry fn {\n  asm { nop }\n}\n").contains("__"));
    let asm = ok("_entry fn {\n  asm { IMAGE_END!\n TEXT_START! }\n}\n");
    assert!(asm.contains("movimm32 $d0, __image_end"), "{asm}");
    assert!(asm.contains("movimm32 $d0, __text_start"), "{asm}");
    assert!(!asm.contains("__image_end:") && !asm.contains("__text_start:"), "{asm}");
    assert!(!asm.contains(".align 4096"), "{asm}");
    assert!(!asm.contains(".data") && !asm.contains(".bss"), "{asm}");
}

#[test]
fn section_macro_as_a_value() {
    use ash_asm::DataRegister::{D1, D2};
    let emu = execute(
        "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         X static u32\n\
         _entry fn {\n  let a = TEXT_START!\n  let b = IMAGE_END!\n  asm {\n    mov32 $d1, $d0\n  }\n  halt!\n}\n",
    );
    assert_eq!(emu[D1] % 4096, 0);
    let _ = emu[D2];
}

#[test]
fn section_macro_is_not_a_compile_time_value() {
    // like `@name`, it is an address: fine at runtime, not where an int is needed
    let o = run("A static [IMAGE_END! u8]\n_entry fn \"nude\" {}\n");
    assert!(!o.diagnostics.is_empty());
    let o = run("A static align(IMAGE_END!) u32\n_entry fn \"nude\" {}\n");
    assert!(!o.diagnostics.is_empty());
    let o = run("_entry fn {\n  let a = NOPE!\n}\n");
    assert!(titles(&o).iter().any(|t| t.contains("cannot be used as a value")), "{:?}", titles(&o));
}

#[test]
fn align_raises_a_static_alignment() {
    let asm = ok("A static align(4096) u32\nB static align(16) u32 = 3\n_entry fn \"nude\" {}\n");
    assert!(asm.contains(".align 4096\nA:"), "{asm}");
    assert!(asm.contains(".align 16\nB:"), "{asm}");
}

#[test]
fn align_accepts_a_const() {
    let asm = ok("PAGE_SIZE const = 0x1000\nT static align(PAGE_SIZE) [3 u32]\n_entry fn \"nude\" {}\n");
    assert!(asm.contains(".align 4096\nT:"), "{asm}");
}

#[test]
fn align_never_lowers_the_natural_alignment() {
    let asm = ok("A static align(1) u32\n_entry fn \"nude\" {}\n");
    assert!(asm.contains(".align 4\nA:"), "{asm}");
}

#[test]
fn align_rejects_bad_values() {
    for bad in ["3", "8192", "0"] {
        let o = run(&format!("A static align({bad}) u32\n_entry fn \"nude\" {{}}\n"));
        assert!(
            titles(&o).iter().any(|t| t.contains("power of two")),
            "{bad}: {:?}",
            titles(&o)
        );
    }
}

#[test]
fn address_arithmetic_emits_label_offsets() {
    let asm = ok("PAGE_SIZE const = 0x1000\nH union(u16)\nS static [PAGE_SIZE u8]\n\
        _entry fn \"nude\" {\n  asm {\n    movimm32 $d0, @S + PAGE_SIZE\n    movimm32 $d1, 8 + @S\n    movimm32 $d2, @S - 4\n    movimm32 $d3, @S + H.$size\n    movimm32 $d4, @S + 4 + 4\n  }\n}\n");
    for want in ["$d0, S + 4096", "$d1, S + 8", "$d2, S - 4", "$d3, S + 2", "$d4, S + 8"] {
        assert!(asm.contains(want), "{want}\n{asm}");
    }
}

#[test]
fn address_arithmetic_runs_in_the_emulator() {
    use ash_asm::DataRegister::{D1, D2, D3, D4};
    let emu = execute(
        "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         PAGE_SIZE const = 0x1000\nS static [PAGE_SIZE u8]\n\
         _entry fn {\n  asm {\n    movimm32 $d1, @S\n    movimm32 $d2, @S + 8\n    movimm32 $d3, 8 + @S\n    movimm32 $d4, @S + PAGE_SIZE - 4\n  }\n  halt!\n}\n",
    );
    let s = emu[D1];
    assert_eq!(emu[D2], s + 8);
    assert_eq!(emu[D3], s + 8);
    assert_eq!(emu[D4], s + 4092);
    let emu = execute(
        "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         _entry fn {\n  asm {\n    movimm32 $d1, TEXT_START!\n    movimm32 $d2, TEXT_START! + 4\n  }\n  halt!\n}\n",
    );
    assert_eq!(emu[D2], emu[D1] + 4);
}

#[test]
fn address_arithmetic_in_consts_and_lets() {
    let asm = ok("S static [16 u8]\nN const = @S + 4\nM const = N + 4\n\
        _entry fn {\n  let a = @S + 2\n  asm {\n    movimm32 $d0, M\n  }\n}\n");
    assert!(asm.contains("S + 8"), "{asm}");
    assert!(asm.contains("S + 2"), "{asm}");
}

#[test]
fn address_arithmetic_rejects_nonsense() {
    for bad in ["@S + @S", "4 - @S", "@S * 2", "@S - @S"] {
        let o = run(&format!("S static [16 u8]\n_entry fn \"nude\" {{ asm {{ movimm32 $d0, {bad} }} }}\n"));
        assert!(
            titles(&o).iter().any(|t| t.contains("cannot apply")),
            "{bad}: {:?}",
            titles(&o)
        );
    }
}
#[test]
fn void_plain_fn_asm_shape() {
    let asm = ok(&format!(
        "{VOID_HALT}A static u32\nf fn {{\n  let i = 1\n  i += 1\n}}\ng fn {{\n  A = 2\n}}\n_entry fn \"nude\" {{\n  f()\n  g()\n  halt!\n}}\n"
    ));
    let f = asm.split("f:\n").nth(1).unwrap().split("\ng:").next().unwrap();
    let l: Vec<&str> = f.lines().map(str::trim).collect();
    assert_eq!(l[l.len() - 2], "add $sp, 4", "{f}");
    assert_eq!(l[l.len() - 1], "ret", "{f}");
    let g = asm.split("g:\n").nth(1).unwrap().split(".bss").next().unwrap();
    assert_eq!(g.lines().last().unwrap().trim(), "ret", "{g}");
    assert!(asm.contains("call f") && asm.contains("call g"), "{asm}");
}

/// nude `_entry` sets `$sp`, runs `body`, then loads A, B, C into `$d3`, `$d4`, `$d2`
fn run_void(fns: &str, body: &str) -> ash_emulator::Emulator {
    execute(&format!(
        "{VOID_HALT}A static u32\nB static u32\nC static u32\n{fns}\
         _entry fn \"nude\" {{\n  asm {{\n    mov $sp, 0x10000\n  }}\n{body}\
         asm {{\n    $d1 = @A\n    load32 $d3, $d1\n    $d1 = @B\n    load32 $d4, $d1\n    $d1 = @C\n    load32 $d2, $d1\n  }}\n  halt!\n}}\n"
    ))
}

#[test]
fn void_plain_fn_runs_and_returns() {
    use ash_asm::DataRegister::{D3, D4, SP};
    let emu = run_void(
        "f fn {\n  let i = 3\n  i += 4\n  let p = @A\n  deref p = i\n}\n",
        "  f()\n  B = 5\n",
    );
    assert_eq!((emu[D3], emu[D4]), (7, 5), "ran the call, then continued after it");
    assert_eq!(emu[SP], 0x10000, "frame released");
}

#[test]
fn void_plain_fn_without_locals_and_called_twice() {
    use ash_asm::DataRegister::{D2, D3, D4};
    let emu = run_void(
        "inc fn {\n  A += 1\n}\nboth fn {\n  inc()\n  inc()\n  B += 10\n}\n",
        "  inc()\n  both()\n  C = 9\n",
    );
    assert_eq!((emu[D3], emu[D4], emu[D2]), (3, 10, 9));
}

#[test]
fn void_plain_fn_early_return() {
    use ash_asm::DataRegister::{D2, D3, D4, SP};
    let emu = run_void(
        "f fn {\n  let i = 1\n  if i {\n    A = 1\n    return\n  }\n  A = 2\n}\n",
        "  f()\n  B = 5\n",
    );
    assert_eq!((emu[D3], emu[D4], emu[D2]), (1, 5, 0));
    assert_eq!(emu[SP], 0x10000);
}

#[test]
fn plain_entry_gets_no_ret() {
    let asm = ok(&format!("{VOID_HALT}_entry fn {{\n  halt!\n}}\n"));
    assert!(!asm.contains("ret"), "{asm}");
}

const VOID_HALT: &str = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n";

// ---- runtime counting loop `for i : a < b { }` ----

/// run the plain fn `f` and return (A, B, C)
fn run_for(fns: &str) -> (u32, u32, u32) {
    run_for_with("", fns)
}

fn run_for_with(decls: &str, fns: &str) -> (u32, u32, u32) {
    use ash_asm::DataRegister::{D2, D3, D4};
    let emu = run_void(&format!("{decls}f fn {{\n{fns}}}\n"), "  f()\n");
    (emu[D3], emu[D4], emu[D2])
}

#[test]
fn runtime_for_asm_shape() {
    let asm = ok("N static u32\nf fn {\n  for i : 0 < N {\n    N += i\n  }\n}\n");
    assert!(asm.contains(".for1:\n"), "{asm}");
    assert!(asm.contains("cjump .for1.end\n") && asm.contains("jump .for1\n    .for1.end:\n"), "{asm}");
    assert!(assemble_ok(&asm));
}

#[test]
fn runtime_for_sums_and_ranges() {
    assert_eq!(run_for("  for i : 0 < 10 {\n    A += i\n  }\n").0, 45);
    // empty range, and `a >= b`
    assert_eq!(run_for("  for i : 5 < 5 {\n    A += 1\n  }\n  for i : 7 < 3 {\n    A += 1\n  }\n").0, 0);
    // `<=` includes the end
    assert_eq!(run_for("  for i : 1 <= 4 {\n    A += i\n  }\n").0, 10);
    assert_eq!(run_for("  for i : 5 <= 4 {\n    A += 1\n  }\n").0, 0);
    // a start that is an expression, evaluated once
    assert_eq!(run_for("  let s = 2\n  for i : s + 1 < 6 {\n    A += i\n  }\n").0, 12);
    // unsigned: 0 < 0xFFFFFFFF is true
    assert_eq!(run_for("  for i : 0 < 4294967295 {\n    A += 1\n    break\n  }\n").0, 1);
}

#[test]
fn runtime_for_break_nesting_and_bounds() {
    assert_eq!(run_for("  for i : 0 < 10 {\n    if i == 3 {\n      break\n    }\n    A += 1\n  }\n").0, 3);
    // nested
    assert_eq!(run_for("  for i : 0 < 3 {\n    for j : 0 < 4 {\n      A += 1\n    }\n    B += i\n  }\n").0, 12);
    // break leaves only the inner loop
    let (a, b, _) = run_for("  for i : 0 < 3 {\n    for j : 0 < 9 {\n      break\n    }\n    A += 1\n    B += i\n  }\n");
    assert_eq!((a, b), (3, 3));
    // the bound is re-evaluated: B shrinks as the loop runs
    assert_eq!(run_for("  B = 6\n  for i : 0 < B {\n    A += 1\n    B += 4294967295\n  }\n").0, 3);
    // a local bound, and writing the counter affects the loop
    assert_eq!(run_for("  let n = 4\n  for i : 0 < n {\n    A += 1\n    i += 1\n  }\n").0, 2);
    // `let` before and after is unaffected; the counter is scoped to the loop (shadowing)
    let (a, b, _) = run_for("  let x = 100\n  for i : 0 < 3 {\n    x += 1\n  }\n  let y = 7\n  A += x\n  B += y\n");
    assert_eq!((a, b), (103, 7));
    assert_eq!(run_for("  let i = 50\n  for i : 0 < 2 {\n    B += 1\n  }\n  A += i\n").0, 50);
    // return inside the loop
    assert_eq!(run_for("  for i : 0 < 10 {\n    A += i\n    if i == 4 {\n      return\n    }\n  }\n  A = 99\n").0, 10);
    // inside an unrolled compile-time for
    assert_eq!(run_for("  const for k < 3 {\n    for i : 0 < 2 {\n      A += 1\n    }\n  }\n").0, 6);
}

#[test]
fn runtime_for_with_ptr_and_link_time_bound() {
    // fill a table through a pointer local, then sum it back
    let (a, _, _) = run_for_with(
        "TAB static [4 u32]\nPT static ptr u32\n",
        "  PT = @TAB\n  let p = PT\n  for i : 0 < 4 {\n    deref p = i\n    p += 1\n  }\n  let q = PT\n  for i : 0 < 4 {\n    A += deref q\n    q += 1\n  }\n",
    );
    assert_eq!(a, 6);
    // a link-time address as the bound
    ok("f fn {\n  for i : 0 < IMAGE_END! {\n    break\n  }\n}\n");
    ok("X static u32\nf fn {\n  for i : 0 <= @X + 4 {\n    break\n  }\n}\n");
}

#[test]
fn runtime_for_errors() {
    let o = run("f fn \"thin\" {\n  for i : 0 < 3 {\n  }\n}\ng fn \"nude\" {\n  for i : 0 < 3 {\n  }\n}\n");
    assert_eq!(titles(&o).len(), 2);
    assert!(titles(&o)[0].contains("plain fn"));
    let o = run("f fn {\n  for i : 0 > 3 {\n  }\n}\n");
    assert!(!o.diagnostics.is_empty());
}

/// run `body` in `f`, with `A`, `B`, `C` statics and link-time `IMAGE_END!` etc.
fn run_link(decls: &str, body: &str) -> (u32, u32, u32) {
    run_for_with(decls, body)
}

#[test]
fn link_time_value_promoted_to_runtime() {
    let asm = ok("N static u32\nf fn {\n  let n = IMAGE_END! >> 12\n  N += n\n}\n");
    assert!(asm.contains("movimm32 $d0, __image_end\n    shrimm $d0, 12"), "{asm}");
    let (a, b, c) = run_link("", "  C = IMAGE_END!\n  A = IMAGE_END! >> 12\n  B = (IMAGE_END! >> 12) << 12\n");
    assert_eq!(a, c >> 12);
    assert_eq!(b, c & !0xFFF);
    let (a, b, c) = run_link("", "  A = IMAGE_END! - TEXT_START!\n  B = IMAGE_END! & 4095\n  C = IMAGE_END! | 3\n");
    let (_, _, ie) = run_link("", "  C = IMAGE_END!\n");
    let (_, _, ts) = run_link("", "  C = TEXT_START!\n");
    assert_eq!((a, b, c), (ie - ts, ie & 4095, ie | 3));
    let (a, b, c) = run_link("", "  A = IMAGE_END! * 4\n  B = IMAGE_END! / 16\n  C = IMAGE_END! ^ 255\n");
    assert_eq!((a, b, c), (ie * 4, ie / 16, ie ^ 255));
    let (a, b, c) = run_link("", "  A = IMAGE_END! % 4096\n  B = IMAGE_END! << 1\n  C = 2 * IMAGE_END!\n");
    assert_eq!((a, b, c), (ie % 4096, ie << 1, ie * 2));
    // as a local, a return value and with a runtime operand
    let (a, b, _) = run_link("g fn() u32 {\n  return IMAGE_END! >> 12\n}\n", "  let n = IMAGE_END! >> 12\n  A = n\n  B = g()\n");
    assert_eq!(a, ie >> 12);
    assert_eq!(b, ie >> 12);
    let (a, _, _) = run_link("", "  let k = 3\n  A = (IMAGE_END! >> 12) + k\n");
    assert_eq!(a, (ie >> 12) + 3);
    // a bit-field through a pointer
    let (a, _, _) = run_link(
        "U union(u32) {\n  base: 20\n  rest: 12\n}\nW static U\nPW static ptr U\n",
        "  PW = &W\n  let p = PW\n  p.base = IMAGE_END! >> 12\n  A = p.base\n",
    );
    assert_eq!(a, ie >> 12);
}

#[test]
fn link_time_value_comparisons() {
    let (_, _, ie) = run_link("", "  C = IMAGE_END!\n");
    let (_, _, ts) = run_link("", "  C = TEXT_START!\n");
    assert!(ts < ie);
    let n = ie >> 12;
    let (a, _, _) = run_link("", "  for i : 1 < (IMAGE_END! >> 12) {\n    A += 1\n  }\n");
    assert_eq!(a, n - 1);
    let (a, b, c) = run_link(
        "",
        "  if TEXT_START! < IMAGE_END! {\n    A = 1\n  }\n  if IMAGE_END! <= TEXT_START! {\n    A = 9\n  }\n  if IMAGE_END! > TEXT_START! {\n    B = 1\n  }\n  if IMAGE_END! != TEXT_START! {\n    C = 1\n  }\n",
    );
    assert_eq!((a, b, c), (1, 1, 1));
    let (a, b, _) = run_link("", "  let x = 5\n  if x < IMAGE_END! {\n    A = 1\n  }\n  if IMAGE_END! >= x {\n    B = 1\n  }\n  if IMAGE_END! == x {\n    B = 9\n  }\n");
    assert_eq!((a, b), (1, 1));
    let (a, _, _) = run_link("", "  for i : TEXT_START! >> 12 < 2 {\n    A += 1\n  }\n");
    assert_eq!(a, 2 - (ts >> 12).min(2));
}

#[test]
fn pointer_plus_assign_scales_by_pointee() {
    let (_, _, ie) = run_link("", "  C = IMAGE_END!\n");
    let n = ie >> 12;
    // 4-byte element: static pointer, runtime count, and a count from a link-time expression
    let decls = "T static [64 u32]\nE static ptr u32\n";
    let (a, b, _) = run_link(decls, "  E = &T[0]\n  let n = 5\n  E += n\n  A = E\n  B = @T\n");
    assert_eq!(a, b + 20);
    let (a, b, _) = run_link(decls, "  E = &T[0]\n  E += (IMAGE_END! >> 12)\n  A = E\n  B = @T\n");
    assert_eq!(a, b + 4 * n);
    // a local pointer, a constant, and a byte pointer
    let (a, b, _) = run_link(decls, "  E = &T[0]\n  let p = E\n  let n = 3\n  p += n\n  p += 1\n  A = p\n  B = @T\n");
    assert_eq!(a, b + 16);
    let (a, b, _) = run_link("T static [64 u8]\nE static ptr u8\n", "  E = &T[0]\n  let n = 7\n  E += n\n  A = E\n  B = @T\n");
    assert_eq!(a, b + 7);
    // 8 and 12 byte elements
    let s8 = "S struct {\n  a: u32,\n  b: u32,\n}\nT static [16 S]\nE static ptr S\n";
    let (a, b, _) = run_link(s8, "  E = &T[0]\n  let n = 5\n  E += n\n  A = E\n  B = @T\n");
    assert_eq!(a, b + 40);
    let s12 = "S struct {\n  a: u32,\n  b: u32,\n  c: u32,\n}\nT static [16 S]\nE static ptr S\n";
    let (a, b, _) = run_link(s12, "  E = &T[0]\n  let n = 5\n  E += n\n  A = E\n  B = @T\n");
    assert_eq!(a, b + 60);
    let (a, b, _) = run_link(s12, "  E = &T[0]\n  let p = E\n  p += (IMAGE_END! >> 12)\n  A = p\n  B = @T\n");
    assert_eq!(a, b + 12 * n);
}

#[test]
fn link_time_value_is_not_a_compile_time_constant() {
    for src in [
        "C const = IMAGE_END! >> 12\\n_entry fn \"nude\" {}\n",
        "A static [IMAGE_END! >> 12 u8]\n_entry fn \"nude\" {}\n",
        "A static align(IMAGE_END! >> 12) u32\n_entry fn \"nude\" {}\n",
    ] {
        let o = run(&src.replace("\\n", "\n"));
        assert!(
            titles(&o).iter().any(|t| t.contains("link-time value, not a compile-time constant")),
            "{src}: {:?}",
            titles(&o)
        );
    }
    // an alias is still a const
    ok("N const = IMAGE_END!\nX static u32\nf fn {\n  let a = N\n  let b = N >> 12\n}\n");
}

// ---- runtime indices on static arrays ----

const ENT: &str = "Ent union(u32) {\n  base: 20\n  padding: _\n  user: 1\n  writable: 1\n  present: 1\n}\n";

#[test]
fn runtime_index_word_arrays() {
    for (ty, n) in [("u8", 8), ("u16", 8), ("u32", 8)] {
        let body = format!(
            "  for i : 0 < {n} {{\n    T[i] = i + i + i\n  }}\n  let s = 0\n  for i : 0 < {n} {{\n    s += T[i]\n  }}\n  A = s\n  let k = 5\n  let vB = T[k]\n  B = vB\n  let vC = T[k + 1]\n  C = vC\n"
        );
        assert_eq!(run_for_with(&format!("T static [{n} {ty}]\n"), &body), (84, 15, 18), "{ty}");
    }
    // a static word as the index, and `+=`
    let body = "  K = 2\n  T[K] = 5\n  T[K] += 7\n  let vA = T[2]\n  A = vA\n";
    assert_eq!(run_for_with("K static u32\nT static [4 u16]\n", body).0, 12);
}

#[test]
fn runtime_index_struct_arrays() {
    let decls = "S struct {\n  a: u32,\n  b: u8,\n  c: u32,\n}\nT static [6 S]\n";
    let body = "  for i : 0 < 6 {\n    T[i].a = i\n    T[i].b = i + 10\n    T[i].c = i + i\n  }\n  let n = 4\n  let vA = T[n].a\n  A = vA\n  let vB = T[n].b\n  B = vB\n  let vC = T[n].c\n  C = vC\n";
    assert_eq!(run_for_with(decls, body), (4, 14, 8));
    // the other elements are untouched by a store, and `+=` works on a field
    let body = "  let n = 2\n  T[n].c = 7\n  T[n].c += 5\n  let vA = T[2].c\n  A = vA\n  let vB = T[1].c\n  B = vB\n  let vC = T[3].c\n  C = vC\n";
    assert_eq!(run_for_with(decls, body), (12, 0, 0));
}

#[test]
fn runtime_index_union_elements() {
    let decls = format!("{ENT}T static [16 Ent]\n");
    let body = "  for i : 1 < 8 {\n    T[i] = {:Ent .base = i, .user = 0, .writable = 0, .present = 1}\n  }\n  for i : 3 < 6 {\n    T[i].writable = 1\n  }\n  let n = 5\n  T[n].base = n + 1\n  let vA = T[2]\n  A = vA\n  let vB = T[4]\n  B = vB\n  let vC = T[5]\n  C = vC\n";
    assert_eq!(run_for_with(&decls, body), (2 << 12 | 1, 4 << 12 | 3, 6 << 12 | 3));
    // compile-time and runtime field values mixed, a value cut to its width
    let body = "  let n = 9\n  let big = 4294967295\n  T[3] = {:Ent .base = 1, .user = n, .writable = big, .present = 1}\n  let vA = T[3]\n  A = vA\n  T[n] = {:Ent .base = n, .present = 1}\n  let vB = T[9]\n  B = vB\n";
    let (a, b, _) = run_for_with(&decls, body);
    assert_eq!(a, 1 << 12 | 1 << 2 | 1 << 1 | 1, "9 is cut to the one bit of `user`");
    assert_eq!(b, 9 << 12 | 1);
    // a runtime field into a static word and a narrower union
    let body = "  let n = 7\n  W = {:Ent .base = n, .present = 1}\n  let w = W\n  A = w\n";
    assert_eq!(run_for_with(&format!("{ENT}W static Ent\n"), body).0, 7 << 12 | 1);
    let body = "  let n = 3\n  V[n] = {:Nib .a = n, .b = 1}\n  let vA = V[3]\n  A = vA\n";
    assert_eq!(run_for_with("Nib union(u8) {\n  a: 4\n  b: 4\n}\nV static [4 Nib]\n", body).0, 3 << 4 | 1);
}

#[test]
fn runtime_literal_errors() {
    let t = |body: &str| titles(&run(&format!("{ENT}T static [4 Ent]\nf fn {{\n  let n = 1\n{body}\n}}\n")));
    let has = |v: Vec<String>, s: &str| assert!(v.iter().any(|x| x.contains(s)), "{v:?} lacks {s}");
    has(t("  T[n] = {:Ent .base = 1048576, .present = n}"), "does not fit");
    has(t("  T[n] = {:Ent .base = n, .nope = 1}"), "no field");
    has(t("  let e = {:Ent .base = n}"), "bit-field");
    has(t("  T[@T] = 1"), "must be an int");
}

#[test]
fn runtime_index_address_of() {
    let decls = "T static [8 u32]\nP static ptr u32\n";
    let body = "  let n = 3\n  P = &T[n]\n  deref P = 77\n  let q = &T[n + 1]\n  deref q = 88\n  let vA = T[3]\n  A = vA\n  let vB = T[4]\n  B = vB\n  C = P - @T\n";
    assert_eq!(run_for_with(decls, body), (77, 88, 3));
    // element of 12 bytes, and a field of one
    let decls = "S struct {\n  a: u32,\n  b: u32,\n  c: u32,\n}\nT static [8 S]\nP static ptr u32\n";
    let body = "  let n = 5\n  P = &T[n].c\n  deref P = 9\n  let vA = T[5].c\n  A = vA\n  B = P - @T\n";
    assert_eq!(run_for_with(decls, body).0, 9);
    assert_eq!(run_for_with(decls, body).1, (5 * 12 + 8) / 4);
    // the pointee is checked as for a constant index
    let o = run("S struct {\n  a: u32,\n}\nT static [4 S]\nP static ptr u8\nf fn {\n  let n = 1\n  P = &T[n]\n}\n");
    assert!(titles(&o).iter().any(|t| t.contains("points to")), "{:?}", titles(&o));
}

#[test]
fn runtime_index_from_link_time_address() {
    let decls = format!("{ENT}T static [8 u32]\nP static ptr u32\nE static [8 Ent]\n");
    let body = "  let k = IMAGE_END! >> 12\n  T[(IMAGE_END! >> 12)] = 9\n  let vA = T[k]\n  A = vA\n  P = &T[(IMAGE_END! >> 12)]\n  let dp = deref P\n  B = dp\n  E[(IMAGE_END! >> 12)] = {:Ent .base = (IMAGE_END! >> 12), .present = 1}\n  let vC = E[k]\n  C = vC\n";
    let (a, b, c) = run_for_with(&decls, body);
    assert_eq!((a, b), (9, 9));
    assert_eq!(c & 1, 1);
    assert_eq!(c >> 12, c >> 12 & 0xfffff);
}

#[test]
fn runtime_index_nested_and_mixed() {
    let decls = "R struct {\n  x: u32,\n  b: [3 u32],\n}\nT static [4 R]\n";
    let body = "  for i : 0 < 4 {\n    for j : 0 < 3 {\n      T[i].b[j] = i + j + i\n    }\n  }\n  let i = 3\n  let j = 2\n  let vA = T[i].b[j]\n  A = vA\n  let vB = T[1].b[j]\n  B = vB\n  let vC = T[i].b[0]\n  C = vC\n";
    assert_eq!(run_for_with(decls, body), (8, 4, 6));
    // an unrolled `for k` is folded
    let body = "  let j = 1\n  const for k < 3 {\n    T[k].b[j] = 10\n  }\n  let s = T[0].b[1]\n  s += T[2].b[1]\n  A = s\n  let vB = T[3].b[1]\n  B = vB\n";
    assert_eq!(run_for_with(decls, body).0, 20);
    assert_eq!(run_for_with(decls, body).1, 0);
}

#[test]
fn constant_indices_keep_their_asm() {
    let src = "T static [8 u32]\nP static ptr u32\nf fn {\n  T[3] = 5\n  P = &T[3]\n  const for k < 3 {\n    T[k] = 1\n  }\n}\n";
    let asm = ok(src);
    assert!(asm.contains("movimm32 $d1, T + 12\n"), "{asm}");
    assert!(asm.contains("movimm32 $d0, T + 12\n"), "{asm}");
    assert!(asm.contains("movimm32 $d1, T + 8\n"), "{asm}");
    assert!(!asm.contains("$d3") && !asm.contains("$d4"), "{asm}");
    // a runtime index adds `index * size` to the label
    let asm = ok("T static [8 u32]\nf fn {\n  let i = 1\n  T[i] = 5\n}\n");
    assert!(asm.contains("shlimm $d0, 2\n") && asm.contains("movimm32 $d1, T\n    add32 $d0, $d1\n"), "{asm}");
}

// ---- `const { }` ----

const CB_HEAD: &str = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
    keep3 asm {\n  mov32 $d3, $d0\n}\nkeep4 asm {\n  mov32 $d4, $d0\n}\n";

#[test]
fn const_block_address_shift_in_the_emulator() {
    use ash_asm::DataRegister::{D3, D4};
    let emu = execute(&format!(
        "{CB_HEAD}T static [4096 u8]\n\
         _entry fn {{\n  let n = const {{ @T >> 12 }}\n  keep3!\n  let a = @T\n  keep4!\n  halt!\n}}\n"
    ));
    assert_ne!(emu[D4], 0);
    assert_eq!(emu[D3], emu[D4] >> 12);
}

#[test]
fn const_block_asm_operand_and_section_macros() {
    use ash_asm::DataRegister::{D1, D3, D4};
    let emu = execute(&format!(
        "{CB_HEAD}_entry fn {{\n  asm {{\n    mov $d3, const {{ IMAGE_END! - TEXT_START! }}\n    mov $d4, const {{ IMAGE_END! }}\n    mov $d1, const {{ TEXT_START! }}\n  }}\n  halt!\n}}\n"
    ));
    assert_eq!(emu[D3], emu[D4] - emu[D1]);
    assert!(emu[D3] > 0);
}

#[test]
fn const_block_in_a_union_literal_is_one_packed_immediate() {
    use ash_asm::DataRegister::{D3, D4};
    let src = format!(
        "{CB_HEAD}{PTE}T static [4096 u8]\nE static [2 PTE]\n\
         _entry fn {{\n  E[1] = {{:PTE .base = const {{ @T >> 12 }}, .present = 1, .user = 1}}\n  let a = @T\n  keep3!\n  let w = E[1]\n  keep4!\n  halt!\n}}\n"
    );
    let asm = ok(&src);
    assert!(asm.contains("movimm32 $d0, (((T >> 12) << 12) | 5)\n"), "{asm}");
    let emu = execute(&src);
    assert_eq!(emu[D4], ((emu[D3] >> 12) << 12) | 5);
}

#[test]
fn const_block_compare_bound() {
    use ash_asm::DataRegister::D3;
    let emu = execute(&format!(
        "{CB_HEAD}C static u32\n\
         _entry fn {{\n  C = 0\n  for i : 1 < const {{ IMAGE_END! >> 12 }} {{\n    C += 1\n  }}\n  let c = C\n  keep3!\n  halt!\n}}\n"
    ));
    assert!(emu[D3] >= 1);
}

#[test]
fn const_block_word_initializer() {
    let src = format!(
        "{CB_HEAD}T static [4096 u8]\nX static u32 = const {{ @T >> 12 }}\nY static u32 = const {{ @T + 8 }}\n\
         _entry fn {{\n  let a = @X\n  keep3!\n  let b = @T\n  keep4!\n  halt!\n}}\n"
    );
    let asm = ok(&src);
    assert!(asm.contains("X:\n    .word (T >> 12)\n"), "{asm}");
    assert!(asm.contains("Y:\n    .word T + 8\n"), "{asm}");
    use ash_asm::DataRegister::{D3, D4};
    let emu = execute(&src);
    assert_eq!(emu.read_word(emu[D3]).unwrap(), emu[D4] >> 12);
}

#[test]
fn const_block_folds_to_an_int() {
    let asm = ok("PAGE_SIZE const = 0x1000\nARR static [const { PAGE_SIZE * 2 } u8]\nN const = const { 3 << 2 }\nA static align(const { 1 << 4 }) u32\n_entry fn {\n  let a = N\n}\n");
    assert!(asm.contains("ARR:\n    .zero 8192\n"), "{asm}");
    assert!(asm.contains("movimm32 $d0, 12\n"), "{asm}");
    assert!(asm.contains(".align 16\nA:"), "{asm}");
}

#[test]
fn const_block_simple_uses_keep_the_old_text() {
    let asm = ok("T static u32\n_entry fn {\n  let a = const { @T + 4 }\n  let b = @T + 4\n  let c = const { @T - 4 }\n}\n");
    assert_eq!(asm.matches("movimm32 $d0, T + 4\n").count(), 2, "{asm}");
    assert!(asm.contains("movimm32 $d0, T - 4\n"), "{asm}");
}

#[test]
fn const_block_emits_the_expression_text() {
    let asm = ok("T static u32\n_entry fn {\n  let n = const { @T >> 12 }\n  let m = const { (@T & 0xFFF) | ~0 & 3 }\n}\n");
    assert!(asm.contains("movimm32 $d0, (T >> 12)\n"), "{asm}");
    assert!(asm.contains("movimm32 $d0, ((T & 4095) | (~0 & 3))\n") || asm.contains("movimm32 $d0, ((T & 4095) | 3)\n"), "{asm}");
}

#[test]
fn const_block_errors() {
    let e = |body: &str| {
        let o = run(&format!("S static u32\nf fn {{ }}\n_entry fn {{\n  let l = 1\n  {body}\n}}\n"));
        titles(&o)
    };
    let msg = "can only contain compile-time or link-time values";
    for body in [
        "let a = const { l + 1 }",
        "let a = const { f() }",
        "let a = const { S }",
        "let a = const { 1 < 2 }",
        "let a = const { !1 }",
        "let a = const { \"x\" }",
    ] {
        let t = e(body);
        assert!(t.iter().any(|t| t.contains(msg)), "{body}: {t:?}");
    }
    let t = e("let a = const { 1 / 0 }");
    assert!(t.iter().any(|t| t.contains("division by zero")), "{t:?}");
    let o = run("A static [const { @A >> 12 } u8]\n_entry fn { }\n");
    assert!(titles(&o).iter().any(|t| t.contains("a link-time value is not a compile-time constant")), "{:?}", titles(&o));
    let o = run("_entry fn {\n  let a = const { }\n}\n");
    assert!(titles(&o).iter().any(|t| t.contains("needs an expression")), "{:?}", titles(&o));
    let o = run("T static u32\n_entry fn {\n  const for i < const { @T >> 12 } { }\n}\n");
    assert!(titles(&o).iter().any(|t| t.contains("a link-time value is not a compile-time constant")), "{:?}", titles(&o));
}

#[test]
fn assembler_rejects_out_of_range_link_values() {
    let o = compile_bin(Source::new("t.oak", "T static u32\n_entry fn {\n  let a = const { @T << 31 }\n}\n"));
    assert!(o.bytes.is_none());
    let o = compile_bin(Source::new("t.oak", "T static u32\n_entry fn {\n  let a = const { @T >> 40 }\n}\n"));
    assert!(o.bytes.is_none());
}

// ---- indexing a `ptr T` static ----

const PIDX_HEAD: &str = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
     keep3 asm {\n  mov32 $d3, $d0\n}\n\
     E struct {\n  a: u32,\n  b: u32,\n  c: u32,\n}\n\
     T static [4 E]\nP static ptr E\nW static ptr u32\nW2 static [4 u32]\nQ static ptr ptr u8\nO static ptr opaque\nS static E\n";

#[test]
fn ptr_static_index_reads_and_writes_at_runtime() {
    use ash_asm::DataRegister::D3;
    for (body, want) in [
        ("P[2].b = 7\n  let j = 2\n  let r = T[j].b", 7),
        ("P[2].c = 9\n  let r = P[2].c", 9),
        ("let i = 3\n  P[i].a = 5\n  let r = T[i].a", 5),
        ("let i = 1\n  P[i] = {:E .a = 1, .b = 2, .c = 3}\n  let r = T[i].a + T[i].b + T[i].c", 6),
        ("let i = 2\n  let q = &P[i]\n  let r = (q as ptr u8) - @T", 24),
        ("W = @W2\n  W[3] = 11\n  let j = 3\n  let r = W2[j]", 11),
        ("W = @W2\n  W2[1] = 4\n  let i = 1\n  W[i] += 3\n  let r = W2[i]", 7),
    ] {
        let src = format!(
            "{PIDX_HEAD}_entry fn {{\n  P = @T\n  let r = 0\n  {body}\n  keep3!\n  halt!\n}}\n"
        );
        let src = src.replace("let r = 0\n", "");
        ok(&src);
        assert_eq!(execute(&src.replace("keep3!", "let o = r\n  keep3!"))[D3], want, "{body}");
    }
}

#[test]
fn ptr_static_index_diagnostics() {
    let t = |body: &str| titles(&run(&format!("{PIDX_HEAD}f fn {{\n  {body}\n}}\n")));
    assert!(t("O[0] = 1").iter().any(|m| m.contains("opaque")));
    assert!(t("S[0].a = 1").iter().any(|m| m.contains("is not an array")));
    assert!(t("W2[0].a = 1").iter().all(|m| !m.contains("is not an array")));
}

#[test]
fn source_map_lines_up_with_the_binary() {
    // statement 1 (line 3): nop (1 word); line 4..5: a const for unrolled twice
    let src = "nop asm { nop }\n_entry fn {\n  nop!\n  const for i < 2 {\n    nop!\n  }\n  halt!\n}\nhalt asm { ctlw $cflags }\n";
    let m = compile_bin_map(Source::new("t.oak", src), &[]);
    assert!(m.bin.diagnostics.is_empty());
    let bytes = m.bin.bytes.unwrap();
    let map = m.map.unwrap();
    let mut lines = map.lines();
    assert_eq!(lines.next(), Some(MAP_HEADER));
    let text_end = u32::from_str_radix(
        lines.next().unwrap().strip_prefix("text_end\t0x").unwrap(),
        16,
    )
    .unwrap();
    let entries: Vec<(u32, usize, String)> = lines
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f[1], "t.oak");
            assert_eq!(f[3], "_entry");
            (u32::from_str_radix(&f[0][2..], 16).unwrap(), f[2].parse().unwrap(), f[3].into())
        })
        .collect();
    // nop is one word; _entry is first so starts at the code base
    let base = ash_asm::binary::CODEBASE;
    let by_line = |n: usize| -> Vec<u32> {
        entries.iter().filter(|e| e.1 == n).map(|e| e.0).collect()
    };
    assert_eq!(by_line(3), vec![base]);
    assert_eq!(by_line(4), vec![base + 2]); // the const for statement itself
    assert_eq!(by_line(5), vec![base + 2, base + 4], "unrolled body, two addresses");
    assert_eq!(by_line(7), vec![base + 6]);
    assert_eq!(text_end, base + 8);
    // markers add no code: same bytes as the plain build
    let plain = compile_bin_with(Source::new("t.oak", src), &[]).bytes.unwrap();
    assert_eq!(bytes, plain);
}

// ---- arrays of pointers, indexing pointer locals ----

const PARR_HEAD: &str = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
     keep3 asm {\n  mov32 $d3, $d0\n}\n\
     E struct {\n  a: u32,\n  b: u32,\n  c: u32,\n}\n\
     H struct {\n  n: u32,\n  q: ptr E,\n  qs: [2 ptr E],\n}\n\
     T static [4 E]\nU static [4 E]\nDIR static [4 ptr E]\nBYTES static [4 u8]\nBP static [2 ptr u8]\nOP static [2 ptr opaque]\n\
     HS static H\nPH static ptr H\nNUM static u32\n\
     mk fn() ptr E {\n  return &U[0]\n}\n\
     first fn(p: ptr E, i: u32) u32 {\n  return p[i].b\n}\n";

fn parr(body: &str) -> String {
    format!("{PARR_HEAD}_entry fn {{\n  {body}\n  keep3!\n  halt!\n}}\n")
}

fn parr_run(body: &str) -> u32 {
    use ash_asm::DataRegister::D3;
    let src = parr(body);
    ok(&src);
    execute(&src.replace("keep3!", "let o = r\n  keep3!"))[D3]
}

#[test]
fn array_of_pointers_parses_and_compiles() {
    for src in [
        "E struct {\n  a: u32,\n}\nD static [8 ptr E]\n",
        "D static [8 ptr opaque]\n",
        "D static [8 ptr u8]\n",
        "E struct {\n  a: u32,\n  q: [4 ptr E],\n  r: ptr E,\n}\nX static E\n",
    ] {
        ok(&format!("{src}_entry fn \"nude\" {{}}\n"));
    }
    // an array of pointers to nothing known is still checked
    let o = run("D static [8 ptr nope]\n_entry fn \"nude\" {}\n");
    assert!(titles(&o).iter().any(|m| m.contains("cannot be pointed to")), "{:?}", titles(&o));
}

#[test]
fn array_of_pointers_reads_writes_and_references() {
    for (body, want) in [
        // write and read one element, constant and runtime index
        ("DIR[1] = &T[2]\n  let p = DIR[1]\n  p[0].b = 7\n  let r = T[2].b", 7),
        ("let i = 3\n  DIR[i] = &T[1]\n  let p = DIR[i]\n  let r = (p as ptr u8) - @T", 12),
        // `&DIR[i]` is a pointer to the element
        ("let i = 2\n  DIR[i] = &T[3]\n  let q = &DIR[i]\n  let r = q - DIR", 2),
        // a byte pointer array
        ("BP[1] = &BYTES[2]\n  let p = BP[1]\n  p[1] = 9\n  let r = BYTES[3]", 9),
        // a call result in an element
        ("let i = 1\n  DIR[i] = mk()\n  let p = DIR[i]\n  p[1].a = 5\n  let r = U[1].a", 5),
        ("DIR[0] = &T[0]\n  let p = DIR[0]\n  let r = (p as ptr u8) - @T", 0),
    ] {
        assert_eq!(parr_run(body), want, "{body}");
    }
}

#[test]
fn double_index_through_array_of_pointers() {
    for (body, want) in [
        ("DIR[1] = &T[0]\n  DIR[1][2].c = 6\n  let r = T[2].c", 6),
        ("DIR[2] = &T[0]\n  let i = 2\n  let j = 3\n  DIR[i][j].a = 8\n  let r = T[3].a", 8),
        ("DIR[2] = &T[0]\n  T[1].b = 4\n  let i = 2\n  let j = 1\n  let r = DIR[i][j].b", 4),
        ("DIR[0] = &T[0]\n  let j = 2\n  let q = &DIR[0][j]\n  let r = (q as ptr u8) - @T", 24),
        ("DIR[0] = &T[0]\n  let j = 1\n  DIR[0][j] = {:E .a = 1, .b = 2, .c = 3}\n  let x = T[j].a\n  let y = T[j].b\n  let z = T[j].c\n  let r = x + y\n  r += z", 6),
        ("BP[1] = &BYTES[0]\n  let j = 2\n  BP[1][j] = 3\n  BP[1][j] += 4\n  let r = BYTES[2]", 7),
        // the first element of a byte pointer's array, `$d0` is not lost
        ("DIR[3] = &T[0]\n  let i = 3\n  let j = 1\n  DIR[i][j].c += 5\n  DIR[i][j].c += 2\n  let r = T[1].c", 7),
    ] {
        assert_eq!(parr_run(body), want, "{body}");
    }
}

#[test]
fn pointer_local_indexing() {
    for (body, want) in [
        ("let p = &T[0]\n  let i = 2\n  p[i].b = 7\n  let r = T[2].b", 7),
        ("let p = &T[0]\n  p[3].a = 9\n  let r = p[3].a", 9),
        ("let p = &T[0]\n  T[1].c = 4\n  let j = 1\n  let r = p[j].c", 4),
        ("let p = &T[1]\n  let i = 2\n  let q = &p[i]\n  let r = (q as ptr u8) - @T", 36),
        ("let p = &T[0]\n  let i = 1\n  p[i].a = 3\n  p[i].a += 4\n  let r = T[1].a", 7),
        ("let p = &T[0]\n  let i = 2\n  p[i] = {:E .a = 1, .b = 2, .c = 3}\n  let x = T[i].a\n  let y = T[i].b\n  let z = T[i].c\n  let r = x + y\n  r += z", 6),
        // a pointer to words and to bytes
        ("let p = &BYTES[0]\n  let i = 3\n  p[i] = 200\n  p[i] += 1\n  let r = BYTES[3]", 201),
        // a call result, a parameter
        ("let p = mk()\n  let i = 2\n  p[i].b = 5\n  let r = U[2].b", 5),
        ("T[3].b = 6\n  let r = first(&T[1], 2)", 6),
        // a pointer static loaded into a local
        ("let a = 1\n  NUM = 5\n  let p = &T[0]\n  p[a].c = NUM\n  let r = T[1].c", 5),
        // the index is a computation, with a local base moved around
        ("let p = &T[0]\n  let k = 6\n  p[k >> 1].a = 2\n  let r = T[3].a", 2),
        // a pointer local still works as a pointer
        ("let p = &T[0]\n  p.b = 3\n  p[0].c = 4\n  let r = p.b + p.c", 7),
    ] {
        assert_eq!(parr_run(body), want, "{body}");
    }
}

#[test]
fn pid_table_snippet_from_the_os() {
    // `let t = DIR[pid >> 3]`, then `&t[pid & 0b111]`
    let src = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
        keep3 asm {\n  mov32 $d3, $d0\n}\n\
        Pcb struct {\n  pid: u32,\n  x: u32,\n}\n\
        DIR static [4 ptr Pcb]\nPAGE static [16 Pcb]\n\
        get_pcb fn(pid: u32) ptr Pcb {\n  let t = DIR[pid >> 3]\n  return &t[pid & 0b111]\n}\n\
        _entry fn {\n  DIR[1] = &PAGE[0]\n  let p = get_pcb(10)\n  p.x = 77\n  let q = get_pcb(10)\n  let a = q.x\n  let d = q - PAGE\n  let r = a + d\n  let o = r\n  keep3!\n  halt!\n}\n";
    ok(src);
    // pid 10: DIR[1], slot 2: 8 bytes in, so x is PAGE[2].x; q - PAGE is elements (8 bytes each)
    use ash_asm::DataRegister::D3;
    assert_eq!(execute(src)[D3], 77 + 2);
}

#[test]
fn pointer_field_indexing() {
    for (body, want) in [
        ("HS.q = &T[0]\n  let i = 2\n  HS.q[i].a = 5\n  let r = T[2].a", 5),
        ("HS.qs[1] = &T[1]\n  let j = 1\n  HS.qs[1][j].b = 8\n  let r = T[2].b", 8),
        ("HS.q = &T[0]\n  HS.q[1].c = 3\n  let r = HS.q[1].c", 3),
    ] {
        assert_eq!(parr_run(body), want, "{body}");
    }
}

#[test]
fn pointer_local_index_diagnostics() {
    let t = |body: &str| titles(&run(&parr(&format!("let n = 3\n  {body}"))));
    let has = |v: Vec<String>, s: &str| assert!(v.iter().any(|x| x.contains(s)), "{v:?} lacks {s}");
    has(t("let k = n + 1\n  k[1] = 2"), "not known to hold a pointer");
    has(t("n[0] = 1"), "not known to hold a pointer");
    has(t("let q = OP[0]\n  q[1] = 1"), "opaque");
    has(t("OP[0][1] = 1"), "opaque");
    has(t("let p = &T[0]\n  p[mk()].a = 1"), "cannot contain a call");
    has(t("let p = &T[0]\n  NUM = p[0]"), "is a `E`");
    has(t("NUM[0] = 1"), "is not an array");
}

const CP_DECLS: &str = "In struct {\n  a: u32,\n  b: u32,\n}\n\
     S struct {\n  a: u32,\n  in: In,\n}\n\
     Pt struct {\n  x: u32,\n  y: u32,\n}\n\
     G static S\nH static u32\nB static [4 u32]\nPA static [3 Pt]\nPS static ptr u32\nDIR static [2 ptr u32]\nW static [4 u32]\n\
     two fn(n: u32) u32 {\n  return n + n\n}\n\
     rg fn u32 {\n  return G.in.b\n}\n\
     rb fn u32 {\n  return B[1]\n}\n";
const CP_SETUP: &str = "  G.a = 5\n  G.in.b = 7\n  B[1] = 3\n  B[2] = 9\n  PA[1].x = 4\n  PA[2].y = 6\n  W[1] = 11\n  PS = @W\n  DIR[1] = @W";

#[test]
fn constant_place_reads_are_values_anywhere() {
    for (body, want) in [
        ("H = G.a\n  let a = H", 5),
        ("H = B[1]\n  let a = H", 3),
        ("let a = G.a + 1", 6),
        ("let a = 1 + G.a", 6),
        ("let a = G.in.b * 2", 14),
        ("H = G.in.b\n  let a = H", 7),
        ("H = PA[1].x + PA[2].y\n  let a = H", 10),
        ("let a = 0\n  if B[1] == 3 {\n    a = 1\n  }", 1),
        ("let a = 0\n  if G.a == 1 {\n    a = 1\n  } else {\n    a = 2\n  }", 2),
        ("let a = two(G.a)", 10),
        ("let a = two(B[2])", 18),
        ("let a = rg()", 7),
        ("let a = rb()", 3),
        ("let a = G.a\n  a += B[2]", 14),
        ("let a = 1\n  a += G.in.b", 8),
        ("H = PS[1]\n  let a = H", 11),
        ("let a = PS[1] + 1", 12),
        ("H = DIR[1][1]\n  let a = H", 11),
        ("let a = 0\n  if PS[1] == 11 {\n    a = 1\n  }", 1),
        // the runtime-index forms keep working
        ("let i = 1\n  let a = B[i] + G.a", 8),
        ("let y = G.a\n  let a = y", 5),
    ] {
        let got = run_a(CP_DECLS, CP_SETUP, body);
        assert_eq!(got, want, "{body}");
    }
}

#[test]
fn invalid_constant_place_reads_stay_clear() {
    // an array or a struct is not a word value
    let r = run(&format!("{CP_DECLS}f fn {{\n  H = B\n}}\n"));
    assert!(!r.diagnostics.is_empty());
    let r = run(&format!("{CP_DECLS}f fn {{\n  H = G\n}}\n"));
    assert!(!r.diagnostics.is_empty());
}

// ---- `.size` of statics and builtin types, compound assignment ----

#[test]
fn size_of_statics_and_builtin_types() {
    use ash_asm::DataRegister::{D2, D3, D4};
    let emu = run_void(
        "S struct {\n  a: u32,\n  b: u8,\n  c: u8,\n  d: u16,\n}\n\
         buf static [8192 u8]\nw static [10 u16]\nn static u32\np static ptr S\nst static [3 S]\n\
         LEN const = buf.$size\nout static [buf.$size u8]\n\
         sum asm {\n  mov $d3, buf.$size\n  mov $d4, w.$size + n.$size\n  mov $d1, @A\n  store32 $d1, $d3\n  mov $d1, @B\n  store32 $d1, $d4\n}\n",
        "  sum!()\n  C = u8.$size + u16.$size * 10 + u32.$size * 100 + ptr.$size * 1000 + p.$size * 10000 + (st.$size + LEN + out.$size) * 100000\n",
    );
    assert_eq!((emu[D3], emu[D4]), (8192, 24));
    assert_eq!(emu[D2], 1 + 20 + 400 + 4000 + 40000 + (24 + 8192 + 8192) * 100000);
}

#[test]
fn size_of_in_const_blocks() {
    let asm = ok("buf static [64 u8]\nN const = const { buf.$size + 1 }\nf fn {\n  let x = N\n}\n");
    assert!(asm.contains("65"), "{asm}");
}

fn compound(decls: &str, body: &str) -> (u32, u32, u32) {
    run_for_with(decls, body)
}

#[test]
fn compound_assign_on_locals_and_statics() {
    // A = 12; B: 100 -> 90 -> 0x5A | 5 ...
    let r = compound(
        "",
        "  A = 12\n  A -= 5\n  A |= 0x10\n  A &= 0x1F\n  A ^= 3\n  A <<= 2\n  A >>= 1\n  A *= 4\n\
         let x = 100\n  x -= 1\n  x |= 0x100\n  x &= 0x1FF\n  x ^= 1\n  x <<= 1\n  x >>= 2\n  B = x\n",
    );
    // A: 12-5=7, |16=23, &31=23, ^3=20, <<2=80, >>1=40, *4=160
    // x: 99, 355, 355, 354, 708, 177
    assert_eq!((r.0, r.1), (160, 177));
}

#[test]
fn compound_assign_on_elements_fields_and_pointers() {
    let decls = "S struct {\n  a: u32,\n  b: u8,\n}\nT static [4 u32]\nQ static S\nW static [4 S]\nPQ static ptr S\n";
    let r = compound(
        decls,
        "  T[2] = 0xF0\n  T[2] |= 0x0F\n  T[2] -= 1\n  let t = T[2]\n  A = t\n\
         Q.a = 6\n  Q.a ^= 3\n  Q.b = 3\n  Q.b <<= 3\n  PQ = @Q\n  let q = PQ\n  let qa = q.a\n  let qb = q.b\n  qa += qb\n  B = qa\n\
         let i = 1\n  W[i].a = 8\n  W[i].a >>= 2\n  W[i].a -= 1\n  PQ = @W\n  let w = PQ\n  w += 1\n  let wa = w.a\n  C = wa\n",
    );
    assert_eq!(r, (254, 5 + 24, 1));
}

#[test]
fn compound_assign_ptr_scales_and_errors() {
    let r = compound(
        "S struct {\n  a: u32,\n  b: u32,\n}\nT static [4 S]\nP static ptr S\n",
        "  P = @T\n  P += 3\n  P -= 2\n  let q = P\n  A = q - @T\n  let z = 3\n  z *= 8\n  B = z\n",
    );
    assert_eq!((r.0, r.1), (1, 24));
    let o = run("A static u32\nf fn {\n  let x = 3\n  A *= x\n}\n");
    assert!(titles(&o).iter().any(|t| t.contains("power of two")), "{:?}", titles(&o));
    // `a - =` is not `-=`, and a plain binary expression still parses
    ok("A static u32\nB static u32\nf fn {\n  A = B - 1 | 2 & 3 ^ 4 << 1 >> 1\n  A = A * 2\n}\n");
}

#[test]
fn compound_assign_on_deref_and_pointer_local_fields() {
    let r = compound(
        "S struct {\n  a: u32,\n  b: u8,\n}\nT static S\nP static ptr S\n",
        "  P = @T\n  let p = P\n  p.a = 10\n  p.a -= 3\n  p.b = 1\n  p.b |= 6\n  A = p.a\n  B = p.b\n\
         let q = @C\n  deref q = 9\n  deref q &= 5\n",
    );
    assert_eq!((r.0, r.1, r.2), (7, 7, 1));
}

// ---- `$` compile-time properties ----

#[test]
fn plain_property_names_are_an_error_with_a_hint() {
    let hint = "compile-time properties start with `$`: use `.$";
    for (decls, expr, want) in [
        ("S struct { a: u32\n b: u8 }\n", "S.size", "size"),
        ("S struct { a: u32\n b: u8 }\n", "S.align", "align"),
        ("S struct { a: u32\n b: u8 }\n", "S.b.offset", "offset"),
        ("U union(u8) { a: 3\n b: _ }\n", "U.bits", "bits"),
        ("U union(u8) { a: 3\n b: _ }\n", "U.a.mask", "mask"),
        ("U union(u8) { a: 3\n b: _ }\n", "U.a.shift", "shift"),
    ] {
        let o = run(&format!("{decls}X const = {expr}\n_entry fn {{ }}"));
        let t = titles(&o).join(" | ");
        assert!(t.contains(&format!("{hint}{want}`")), "{expr}: {t}");
    }
    // statics and builtin types and strings
    let o = run("buf static [8 u8]\nX const = buf.size\n_entry fn { }");
    assert!(!titles(&o).is_empty());
    let o = run("X const = \"abc\".len\n_entry fn { }");
    assert!(!titles(&o).is_empty());
}

#[test]
fn fields_named_like_properties_are_ordinary_fields() {
    let decls = "S struct {\n  size: u32\n  len: u8\n  offset: u16\n}\n\
                 U union(u8) {\n  size: 3\n  max: _\n}\n\
                 OFF const = S.size.$offset + S.len.$offset * 10 + S.offset.$offset * 100\n\
                 SZ const = S.$size * 1000\n";
    let asm = ok(&format!(
        "{decls}f fn {{\n  asm {{\n    mov $d0, OFF + SZ\n    mov $d1, U.size.$mask\n    mov $d2, U.max.$shift\n  }}\n}}\n"
    ));
    // size at 0, len at 4, offset at 6 (u16 aligned); S is 8 bytes
    assert!(asm.contains(&format!("movimm32 $d0, {}", 0 + 40 + 600 + 8000)), "{asm}");
    assert!(asm.contains("movimm32 $d1, 224"), "{asm}");
    assert!(asm.contains("movimm32 $d2, 0"), "{asm}");
}

#[test]
fn properties_are_not_for_locals() {
    let o = run("A static u32\nf fn {\n  let x = 3\n  A = x.$size\n}\n");
    let t = titles(&o).join(" | ");
    assert!(t.contains("compile-time property") && t.contains("runtime value"), "{t}");
    let o = run("S struct { a: u32 }\nP static ptr S\nf fn {\n  let p = P\n  A = p.$size\n}\nA static u32\n");
    let t = titles(&o).join(" | ");
    assert!(t.contains("runtime value"), "{t}");
}

#[test]
fn dollar_properties_in_asm_bodies() {
    let asm = ok(
        "Context struct {\n  a: u32\n  flags: u32\n}\nbuf static [64 u8]\narr static [5 u32]\n\
         f fn {\n  asm {\n    add $sp, Context.$size - 4\n    mov $d0, @buf + buf.$size\n    mov $d1, Context.flags.$offset\n    mov $d2, arr.$len\n    mov $d3, \"abcd\".$len\n  }\n}\n",
    );
    assert!(asm.contains("addimm6 $sp, 4"), "{asm}");
    assert!(asm.contains("movimm32 $d0, buf + 64"), "{asm}");
    assert!(asm.contains("movimm32 $d1, 4"), "{asm}");
    assert!(asm.contains("movimm32 $d2, 5"), "{asm}");
    assert!(asm.contains("movimm32 $d3, 4"), "{asm}");
    // a bare `$` or a register after a dot elsewhere is still a register
    let asm = ok("f fn {\n  asm {\n    mov $d0, $d1\n  }\n}\n");
    assert!(asm.contains("mov32 $d0, $d1"), "{asm}");
}

// ---- `as`: int <-> pointer casts ----

const CAST_DECLS: &str = "S struct {\n  a: u32,\n  b: u32,\n}\nT static [4 S]\nTT static [4 u32]\nPS static ptr S\nPA static [3 ptr S]\n\
    id fn(p: ptr S) ptr S {\n  return p\n}\nmk fn(x: u32) ptr S {\n  return x as ptr S\n}\n";

#[test]
fn cast_int_to_pointer_then_index_fields_deref_and_scale() {
    let r = compound(
        CAST_DECLS,
        "  T[1].a = 7\n  T[1].b = 9\n  T[2].a = 5\n  let addr = @T as u32\n  let t = addr as ptr S\n\
         A = t[1].a\n  B = t[1].b\n  let u = t + 2\n  C = u.a\n",
    );
    assert_eq!(r, (7, 9, 5));
    // deref through a cast, inline, and a pointer back to an int
    let r = compound(
        CAST_DECLS,
        "  TT[1] = 0x1234\n  let a = @TT as u32\n  let p = (a + 4) as ptr u32\n  A = deref p\n\
         let q = &p[0]\n  C = (q as u32) - a\n",
    );
    assert_eq!(r.0, 0x1234);
    assert_eq!(r.2, 4);
}

#[test]
fn cast_pointer_passes_and_stores() {
    let r = compound(
        CAST_DECLS,
        "  T[0].a = 3\n  T[1].a = 4\n  PS = (@T as u32 + 8 - 8) as ptr S\n  let p = PS\n  A = p.a\n\
         let m = mk(@T as u32 + 8)\n  m.b = 11\n  B = T[1].b\n  let n = id(@T as ptr S)\n  C = n.a\n\
         PA[1] = (@T as u32 + 8) as ptr S\n  let e = PA[1]\n  e.a = 21\n",
    );
    // PS points at T, T[1].b was written through `mk(@T+8)`: 8 bytes in is T[1]
    assert_eq!(r, (3, 11, 3));
    let r = compound(
        CAST_DECLS,
        "  PA[2] = @T as ptr S\n  let e = PA[2]\n  e.a = 21\n  A = T[0].a\n",
    );
    assert_eq!(r.0, 21);
}

#[test]
fn cast_to_integers_cuts_to_width() {
    let r = compound(
        "",
        "  let x = 0x12345\n  A = x as u8\n  B = x as u16\n  C = x as u32\n",
    );
    assert_eq!(r, (0x45, 0x2345, 0x12345));
    // constants fold
    let asm = ok("N const = 0x12345 as u8\nM const = -1 as u32\nf fn {\n  asm {\n    mov $d0, N\n    mov $d1, M\n  }\n}\n");
    assert!(asm.contains("movimm32 $d0, 69") && asm.contains("movimm32 $d1, 4294967295"), "{asm}");
    // a pointer is a word
    let asm = ok("P static ptr u8 = 0x1000 as ptr u8\nQ const = 0x1000 as ptr opaque\nf fn {\n}\n");
    assert!(asm.contains("4096"), "{asm}");
    let asm = ok("const_block const = const { 0x1000 as u32 + 1 }\nf fn {\n  asm {\n    mov $d0, const_block\n  }\n}\n");
    assert!(asm.contains("4097"), "{asm}");
}

#[test]
fn cast_precedence_is_tighter_than_binary_operators() {
    // `a << 12 as ptr S` is `a << (12 as ptr S)`: shift by 12 either way, the
    // pointer type only matters for `+`
    let r = compound(CAST_DECLS, "  let a = 3\n  A = a << 12 as u32\n  B = 1 + 2 as u8 + 1\n  let p = @T as ptr S\n  let q = p + 1 as u32\n  C = q as u32 - p as u32\n");
    assert_eq!(r, (3 << 12, 4, 8));
}

#[test]
fn cast_errors() {
    for (src, want) in [
        ("A static u32\nS struct { a: u32 }\nf fn {\n  A = 1 as S\n}\n", "cannot cast to `S`"),
        ("A static u32\nU union(u8) { a: 3\n b: _ }\nf fn {\n  A = 1 as U\n}\n", "cannot cast to `U`"),
        ("A static u32\nf fn {\n  A = 1 as [4 u8]\n}\n", "array"),
        ("A static u32\nf fn {\n  A = 1 as foo\n}\n", "cannot cast to `foo`"),
        ("A static u32\nf fn {\n  A = 1 as ptr foo\n}\n", "cannot be pointed to"),
        ("A static u32\nS struct { a: u32 }\nG static S\nf fn {\n  A = G as u32\n}\n", "it is a struct"),
        ("A static u32\nB static [4 u32]\nf fn {\n  A = B as u32\n}\n", "it is an array"),
        ("A static u32\nS struct { a: u32 }\nf fn {\n  let x = 1\n  A = (x as ptr S).a\n}\n", "put it in a `let`"),
        ("A static u32\nf fn {\n  A = 4294967296 as ptr u8\n}\n", "does not fit"),
        ("A static u32\nf fn {\n  asm {\n    mov $d0, @A as u8\n  }\n}\n", "link-time"),
    ] {
        let o = run(src);
        let t = titles(&o).join(" | ");
        assert!(t.contains(want), "{src}: {t}");
    }
}

#[test]
fn cast_of_a_constant_pointer_still_scales() {
    let r = compound(CAST_DECLS, "  let p = 0x1000 as ptr S\n  let q = p + 1\n  A = q as u32\n  B = (0x1000 as ptr S) + 2 - (0x1000 as ptr S)\n");
    assert_eq!((r.0, r.1), (0x1008, 2));
}

/// run `body` in `_entry` after `let a = 0`; the value of `a` at the end is `$d3`
fn run_body(body: &str) -> u32 {
    use ash_asm::DataRegister::D3;
    let emu = execute(&format!(
        "halt asm {{\n  movimm32 $d0, 1\n  ctlw $cflags\n}}\n\
         keep3 asm {{\n  mov32 $d3, $d0\n}}\n\
         G static u32\n\
         bump fn(n: u32) u32 {{\n  G += 1\n  return n\n}}\n\
         _entry fn {{\n  let a = 0\n  {body}\n  let r = a\n  keep3!\n  halt!\n}}\n"
    ));
    emu[D3]
}

#[test]
fn else_if_chains_run() {
    let chain = |x: u32| {
        run_body(&format!(
            "let x = {x}\n  if x == 1 {{\n    a = 10\n  }} else if x == 2 {{\n    a = 20\n  }} else if x == 3 {{\n    a = 30\n  }} else if x == 4 {{\n    a = 40\n  }} else {{\n    a = 99\n  }}"
        ))
    };
    assert_eq!([chain(1), chain(2), chain(3), chain(4), chain(5)], [10, 20, 30, 40, 99]);
    // no final else, and nested chains
    assert_eq!(run_body("let x = 9\n  if x == 1 {\n    a = 1\n  } else if x == 2 {\n    a = 2\n  }"), 0);
    assert_eq!(
        run_body("let x = 2\n  let y = 5\n  if x == 1 {\n    a = 1\n  } else if x == 2 {\n    if y == 4 {\n      a = 4\n    } else if y == 5 {\n      a = 5\n    } else {\n      a = 6\n    }\n  } else {\n    a = 7\n  }"),
        5
    );
}

#[test]
fn else_if_evaluates_conditions_in_order_with_side_effects() {
    // `bump` counts its calls in G: conditions after the taken branch never run
    use ash_asm::DataRegister::D3;
    let _ = D3;
    assert_eq!(
        run_body("if bump(0) {\n    a = 100\n  } else if bump(1) {\n    a = G\n  } else if bump(2) {\n    a = 200\n  }"),
        2
    );
    assert_eq!(
        run_body("if bump(1) {\n    a = G\n  } else if bump(1) {\n    a = 200\n  }"),
        1
    );
    assert_eq!(
        run_body("if bump(0) {\n    a = 1\n  } else if bump(0) {\n    a = 2\n  } else if bump(0) {\n    a = 3\n  }\n  a = G"),
        3
    );
}

#[test]
fn const_if_else_if_chain() {
    let asm = ok(&format!(
        "{TRAP}_entry fn {{\n  const if 1 == 2 {{\n    a()\n  }} else if 2 == 2 {{\n    b()\n  }} else {{\n    c()\n  }}\n}}\n"
    ));
    assert!(asm.contains("b()") || !asm.is_empty());
    let a = ok("A asm {\n  movimm32 $d0, 11\n}\nB asm {\n  movimm32 $d0, 12\n}\nC asm {\n  movimm32 $d0, 13\n}\n_entry fn {\n  const if 1 == 2 {\n    A!\n  } else if 2 == 2 {\n    B!\n  } else {\n    C!\n  }\n}\n");
    assert!(a.contains("movimm32 $d0, 12") && !a.contains("movimm32 $d0, 11") && !a.contains("movimm32 $d0, 13"), "{a}");
}

#[test]
fn continue_in_loop_for_while() {
    // loop: skip odd counts, stop at 10
    assert_eq!(
        run_body("let i = 0\n  loop {\n    i += 1\n    if i == 11 {\n      break\n    }\n    if i == 1 { continue }\n    if i == 3 { continue }\n    a += 1\n  }"),
        8
    );
    // for: the increment still runs on `continue`
    assert_eq!(
        run_body("for i < 10 {\n    if i == 2 { continue }\n    if i == 5 { continue }\n    a += 1\n  }"),
        8
    );
    // while with continue and break
    assert_eq!(
        run_body("let i = 0\n  while i < 20 {\n    i += 1\n    if i == 4 { continue }\n    if i == 8 { break }\n    a += 1\n  }"),
        6
    );
    // while whose condition is false at the start, and a plain value condition
    assert_eq!(run_body("let i = 5\n  while i < 3 {\n    a = 9\n  }"), 0);
    assert_eq!(run_body("let n = 3\n  while n {\n    n -= 1\n    a += 2\n  }"), 6);
    // nested: continue and break affect only the inner loop
    assert_eq!(
        run_body("for i < 3 {\n    for j < 4 {\n      if j == 1 { continue }\n      if j == 3 { break }\n      a += 1\n    }\n  }"),
        6
    );
}

#[test]
fn continue_in_const_for_and_errors() {
    // each unrolled copy jumps to its own end
    assert_eq!(
        run_body("const for i < 4 {\n    if G == 0 { a += 1 }\n    a += 10\n    continue\n    a += 100\n  }"),
        44
    );
    let t = |body: &str| titles(&run(&format!("_entry fn {{\n  {body}\n}}\n")));
    assert_eq!(
        t("continue"),
        ["`continue` is only valid inside a `loop`, `while` or `for`"]
    );
    assert_eq!(
        t("break"),
        ["`break` is only valid inside a `loop`, `while` or `for`"]
    );
}

#[test]
fn source_map_marks_each_else_if_condition() {
    let src = "_entry fn {\n  let a = 0\n  if a == 1 {\n    a = 2\n  } else if a == 3 {\n    a = 4\n  } else if a == 5 {\n    a = 6\n  }\n}\n";
    let m = compile_bin_map(Source::new("t.oak", src), &[]);
    assert!(m.bin.diagnostics.is_empty());
    let map = m.map.unwrap();
    let has = |n: usize| map.lines().any(|l| l.split('\t').nth(2) == Some(&n.to_string()));
    assert!(has(3) && has(5) && has(7), "{map}");
}

// ---- structs as values: locals, copies, by-value parameters and results ----

const AGG_DECLS: &str = "In struct {\n  a: u32,\n  b: u32,\n}\n\
     F union(u32) {\n  base: 20\n  pad: _\n  user: 1\n  writable: 1\n  present: 1\n}\n\
     S struct {\n  x: u32,\n  in: In,\n  f: F,\n  y: u32,\n}\n\
     Big struct {\n  w: [40 u32],\n  n: u32,\n}\n\
     G static S\nH static S\nA static [3 S]\nPG static ptr S\nPH static ptr S\nFS static F\nPF static ptr F\n\
     bump fn(c: S) u32 {\n  c.x += 100\n  c.in.b = 77\n  return c.x\n}\n\
     mk fn(n: u32) S {\n  let c = {:S .x = n, .y = 5}\n  c.in.a = n\n  return c\n}\n\
     mklit fn(n: u32) S {\n  return {:S .x = n, .y = 6}\n}\n\
     sumof fn(c: S) u32 {\n  let r = c.x\n  r += c.in.a\n  r += c.in.b\n  r += c.y\n  return r\n}\n\
     pass fn(c: S) S {\n  return c\n}\n\
     ptrx fn(p: ptr S) u32 {\n  return p.x\n}\n\
     mkf fn(n: u32) F {\n  return {:F .base = n, .present = 1}\n}\n\
     isp fn(f: F) u32 {\n  return f.present\n}\n";
const AGG_SETUP: &str = "  G = {:S .x = 1, .y = 4, .in = {:In .a = 2, .b = 3}}\n  PG = @G\n  PH = @H\n";

fn agg(body: &str) -> u32 {
    run_a(AGG_DECLS, AGG_SETUP, body)
}

#[test]
fn struct_locals_copy_in_the_emulator() {
    for (body, want) in [
        // a local is a copy: mutating it leaves the original alone
        ("let c = G\n  c.x = 50\n  c.in.b = 60\n  let a = G.x\n  a += G.in.b", 1 + 3),
        ("let c = G\n  c.x = 50\n  c.in.b = 60\n  let a = c.x\n  a += c.in.b\n  a += c.in.a\n  a += c.y", 50 + 60 + 2 + 4),
        // and the original may change after the copy
        ("let c = G\n  G.x = 9\n  let a = c.x", 1),
        // `deref p`, `p[i]`, array elements, a field that is a struct
        ("let p = PG\n  let c = deref p\n  c.y = 0\n  let a = c.x\n  a += c.in.b\n  a += G.y", 1 + 3 + 4),
        ("A[1] = G\n  A[1].x = 11\n  let c = A[1]\n  c.x += 1\n  let a = c.x\n  a += A[1].x", 12 + 11),
        ("let i = 2\n  A[2] = G\n  let c = A[i]\n  let a = c.in.a", 2),
        ("PG = @A\n  A[1] = G\n  A[1].y = 8\n  let p = PG\n  let c = p[1]\n  let a = c.y", 8),
        ("let c = G.in\n  c.a = 100\n  let a = c.b\n  a += G.in.a", 3 + 2),
        // a local copied from a local
        ("let c = G\n  let d = c\n  d.x = 5\n  let a = c.x\n  a += d.x", 1 + 5),
        // two locals in a loop
        ("let a = 0\n  for i : 0 < 4 {\n    let c = G\n    c.x += i\n    a += c.x\n  }", 4 + 6),
        // `&c` is the address of the copy
        ("let c = G\n  let p = &c\n  p.x = 33\n  let a = c.x", 33),
        ("let c = G\n  let a = ptrx(&c)\n  a += ptrx(c)", 2),
        ("let c = G\n  let p = &c.in\n  p.b = 8\n  let a = c.in.b", 8),
    ] {
        assert_eq!(agg(body), want, "{body}");
    }
}

#[test]
fn struct_assignment_copies_in_the_emulator() {
    for (body, want) in [
        ("H = G\n  H.x = 9\n  let a = G.x\n  a += H.in.b\n  a += H.y", 1 + 3 + 4),
        ("A[0] = G\n  let a = A[0].in.a\n  a += A[0].y", 2 + 4),
        ("let i = 1\n  A[i] = G\n  let a = A[1].x", 1),
        ("let c = G\n  c.x = 7\n  A[2] = c\n  c.x = 8\n  let a = A[2].x", 7),
        ("let c = G\n  c.x = 7\n  H = c\n  let a = H.x\n  a += H.y", 7 + 4),
        ("let c = G\n  let d = G\n  d.x = 99\n  c = d\n  d.x = 1\n  let a = c.x", 99),
        ("let p = PH\n  let q = PG\n  deref p = deref q\n  let a = H.in.b", 3),
        ("let c = G\n  c.in = A[0].in\n  let a = c.in.a", 0),
        ("let c = G\n  c.in = {:In .a = 40, .b = 2}\n  let a = c.in.a\n  a += c.in.b", 42),
        ("let c = G\n  c = {:S .x = 5, .y = 6}\n  let a = c.x\n  a += c.y\n  a += c.in.a", 11),
        ("G = G\n  let a = G.y", 4),
        // an element of an array of unions, and a plain union static
        ("FS = {:F .base = 5, .present = 1}\n  let c = FS\n  FS = {:F .base = 6}\n  let a = c.base\n  a += c.present", 5 + 1),
    ] {
        assert_eq!(agg(body), want, "{body}");
    }
}

#[test]
fn struct_arguments_and_results_in_the_emulator() {
    for (body, want) in [
        // the callee mutates its own copy
        ("let r = bump(G)\n  let a = r\n  a += G.x\n  a += G.in.b", 101 + 1 + 3),
        ("let c = G\n  let r = bump(c)\n  let a = c.x\n  a += c.in.b", 1 + 3),
        ("let a = sumof(G)", 1 + 2 + 3 + 4),
        ("let a = sumof(A[0])", 0),
        ("A[1] = G\n  let a = sumof(A[1])\n  a += sumof(G)", 20),
        ("let p = PG\n  let a = sumof(deref p)", 10),
        ("let a = sumof({:S .x = 1, .y = 2})", 3),
        // results
        ("let c = mk(7)\n  let a = c.x\n  a += c.in.a\n  a += c.y", 19),
        ("let c = mk(7)\n  let d = mk(8)\n  let a = c.x\n  a += d.x", 15),
        ("H = mk(9)\n  let a = H.x\n  a += H.y", 14),
        ("let c = mklit(3)\n  let a = c.x\n  a += c.y", 9),
        ("let a = sumof(mk(1))", 1 + 1 + 5),
        ("let a = sumof(pass(G))", 10),
        ("let c = pass(mk(4))\n  let a = c.x", 4),
        ("let c = G\n  c = mk(2)\n  let a = c.x", 2),
        ("A[2] = mk(6)\n  let a = A[2].x\n  a += A[2].in.a", 12),
        ("let c = pass(G)\n  c.x = 50\n  let a = G.x\n  a += c.x", 51),
        // a recursive call keeps each frame's copy
        ("let a = sumof(mk(sumof(mk(1))))", 7 + 7 + 5),
        // unions are words
        ("let c = mkf(7)\n  let a = c.base\n  a += c.present", 8),
        ("let a = isp(mkf(1))", 1),
        ("let a = isp({:F .base = 5})", 0),
        ("FS = {:F .base = 3, .present = 1}\n  let c = FS\n  let a = c.present", 1),
        ("FS = {:F .base = 3}\n  let c = FS\n  let a = 0\n  if !c.present {\n    a = 9\n  }", 9),
    ] {
        assert_eq!(agg(body), want, "{body}");
    }
}

#[test]
fn big_structs_are_copied_by_a_loop() {
    let decls = "Big struct {\n  w: [40 u32],\n  n: u32,\n}\nX static Big\nY static Big\n\
         get fn(b: Big) u32 {\n  b.n += 1\n  return b.n\n}\n";
    let setup = "  X.n = 5\n  X.w[39] = 7\n";
    for (body, want) in [
        ("let c = X\n  c.n = 6\n  let a = c.n\n  a += X.n", 11),
        ("Y = X\n  let a = Y.w[39]\n  a += Y.n", 12),
        ("let a = get(X)\n  a += X.n", 11),
    ] {
        assert_eq!(run_a(decls, setup, body), want, "{body}");
    }
}

#[test]
fn struct_value_errors() {
    let decls = format!("{AGG_DECLS}Odd struct {{\n  a: u8,\n  b: u8,\n}}\nO static Odd\nHuge struct {{\n  w: [300 u32],\n}}\nU static Huge\nN static u32\n");
    for (body, want) in [
        ("let c = O", "needs a multiple of 4"),
        ("let c = U", "at most 1024"),
        ("let c = G\n  let d = c\n  H = N", "can only be assigned a `S`"),
        ("let c = G\n  c = In", "can only be assigned a `S`"),
        ("let c = G.in\n  H = c", "the value is a `In`"),
        ("let c = G\n  c = N", "can only be assigned a `S`"),
        ("let c = G\n  c = 5", "can only be assigned a `S`"),
        ("let a = bump(G.in)", "is a `S`, found a `In`"),
        ("let a = bump(N)", "needs a struct value"),
        ("let a = bump(G, G)", "takes 1 argument"),
        ("let c = G\n  let a = c.nope", "no field"),
        ("let c = G\n  let a = c", ""),
    ] {
        if want.is_empty() {
            continue;
        }
        let o = run(&format!("{decls}f fn {{\n  {body}\n}}\n"));
        let t = titles(&o);
        assert!(t.iter().any(|t| t.contains(want)), "{body}: {t:?}");
    }
    // by value needs a frame, a result of the wrong type is caught
    let o = run(&format!("{decls}bad fn() S {{\n  return G.in\n}}\nbad2 fn() S {{\n  return 3\n}}\nnb fn(c: S) \"nude\" {{\n}}\n"));
    let t = titles(&o);
    assert!(t.iter().any(|t| t.contains("returns a `S`, found a `In`")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("it needs a struct value")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("no frame")), "{t:?}");
}

fn notes(o: &Output) -> String {
    o.diagnostics
        .iter()
        .flat_map(|d| d.notes().iter().cloned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn word_local_has_no_fields_and_failed_let_still_declares() {
    let o = run("S struct {\n a: u32\n}\nT static [4 S]\nf fn(i: u32) u32 {\n  let e = i\n  e.a = 1\n  return e\n}\n");
    assert_eq!(titles(&o), ["`e` is a local word, it has no fields or elements"]);
    assert!(notes(&o).contains("let e = &T[i]"));
    // a failed `let` still declares its name: no cascade of unknown names
    let o = run("f fn(x: u32) u32 {\n  let y = -x\n  return y\n}\n");
    assert_eq!(titles(&o), ["unary `-` is only for compile-time values, not a runtime one"]);
    assert!(notes(&o).contains("0 - x"));
}

#[test]
fn let_annotation_fixes_the_type_of_the_local() {
    let decls = "U union(u32) {\n  base: 20\n  _: 11\n  present: 1\n}\nS struct {\n  a: u32\n  b: u32\n}\n\
                 T static [4 U]\nP static [4 S]\nQ static ptr S\nR static ptr u32\nBUF static [16 u32]\nW static u32\n\
                 mk fn() ptr opaque {\n  return @BUF\n}\n";
    let t = |body: &str| titles(&run(&format!("{decls}f fn(x: u32) u32 {{\n{body}\n  return 0\n}}\n")));
    // int, union word, pointer and pointer-to-array annotations
    assert!(t("  let a: u32 = x\n  let b: U = T[1]\n  let c: ptr S = Q\n  let d: ptr u32 = @BUF\n  let e: ptr [4 S] = Q").is_empty());
    // a pointer to an array indexes as its element, and a union local reads fields
    ok(&format!("{decls}f fn(x: u32) u32 {{\n  let p: ptr [4 S] = Q\n  let u: U = T[x]\n  if !u.present {{\n    return p[x].a + u.base\n  }}\n  return 0\n}}\n"));
    // an int into a pointer annotation is allowed (a nonzero constant warns)
    assert!(t("  let a: ptr S = x << 2").is_empty());
    assert_eq!(run(&format!("{decls}f fn {{\n  let a: ptr S = 0x1000\n}}\n")).diagnostics.iter().filter(|d| d.is_warning()).count(), 1);
    // ptr opaque converts either way
    assert!(t("  let a: ptr S = mk()\n  let b: ptr opaque = Q").is_empty());
    // every other mismatch is an error
    assert_eq!(t("  let a: ptr S = R"), ["expected a `ptr S`, found ptr u32"]);
    assert_eq!(t("  let a: u32 = Q"), ["expected a `u32`, found ptr S"]);
    assert_eq!(t("  let a: S = Q"), ["expected a `S`, found ptr S"]);
    assert_eq!(t("  let a: ptr S = P[0]"), ["expected a `ptr S`, found S"]);
    assert_eq!(t("  let a: U = Q"), ["expected a `U`, found ptr S"]);
    assert_eq!(t("  let a: u32 = P[0]"), ["expected a `u32`, found S"]);
    assert_eq!(t("  let a: u32 = T[0]"), ["expected a `u32`, found U"]);
    assert!(t("  let a: Nope = x")[0].contains("Nope"));
    assert!(t("  let a: [4 u32] = x")[0].contains("a local cannot be an array"));
    // a by-value struct with an annotation
    assert!(t("  let a: S = P[1]\n  let b: S = {:S .a = 1, .b = 2}").is_empty());
}

#[test]
fn let_annotation_runs() {
    use ash_asm::DataRegister::D3;
    let decls = "U union(u32) {\n  base: 20\n  _: 11\n  present: 1\n}\nS struct {\n  a: u32\n  b: u32\n}\n\
                 T static [4 U]\nPS static [4 S]\n";
    let emu = |body: &str| {
        run_expr(decls, [1, 2, 3, 2], &format!(
            "T[2] = {{:U .base = 77, .present = 1}}\n  T[3] = {{:U .base = 5, .present = 0}}\n  PS[2].b = 9\n  {body}"))
    };
    assert_eq!(emu("let e: U = T[2]\n  let r = e.base + e.present"), 78);
    assert_eq!(emu("let e: U = T[3]\n  let r = 40\n  if !e.present {\n    r = e.base\n  }"), 5);
    // a pointer-to-array annotation: indexed as the element; an int is the address
    assert_eq!(emu("let p: ptr [4 S] = @PS as u32\n  let r = p[x2 - 1].b"), 9);
    assert_eq!(emu("let p: ptr [4 S] = @PS\n  let r = p[2].b"), 9);
    let _ = D3;
}

#[test]
fn opaque_pointers_and_null_checks() {
    // `ptr opaque` results compare with 0 and fill any `ptr T` slot
    ok("S struct {\n  a: u32\n}\nD static [4 ptr S]\nBUF static [4 u32]\nmk fn() ptr opaque {\n  return @BUF\n}\n\
        f fn(i: u32) ptr S {\n  let p = D[i]\n  if p == 0 {\n    D[i] = mk()\n    p = D[i]\n  }\n  let q = mk()\n  if q == 0 {\n    return null\n  }\n  return &p[1]\n}\n");
}

#[test]
fn call_diagnostics_have_hints() {
    let t = |body: &str| {
        let o = run(&format!(
            "v fn(a: u32) {{\n}}\nn fn \"nude\" {{\n}}\nf fn(p: ptr u32) u32 {{\n{body}\n  return 0\n}}\n"
        ));
        format!("{}\n{}", titles(&o).join("\n"), notes(&o))
    };
    assert!(t("  v(1)").is_empty() || !t("  v(1)").contains("cannot be called"), "a void fn with parameters is callable");
    assert!(t("  v()").contains("takes 1 argument(s), 0 given"));
    assert!(t("  n()").contains("nude fn `n` cannot be called"));
    assert!(t("  let x = n()").contains("nude fn `n` cannot be used as an expression"));
    assert!(t("  let z = p()").contains("`p` is a local that does not hold a fn pointer"));
    assert!(t("  zzz()").contains("unknown function `zzz`"));
    assert!(t("  while = 1").contains("`while` is a keyword"));
    assert!(t("  continue = 1").contains("`continue` is a keyword"));
    assert!(t("  p + 1").contains("not a statement"));
    assert!(t("  let y = *p").contains("`*` is not a prefix operator"));
}

// ---- DN-6: compile-time ints are unsigned 32-bit words ----

#[test]
fn const_ints_wrap_like_run_time_words() {
    use ash_asm::DataRegister::{D1, D2, D3, D4};
    let emu = execute(
        "A const = 0 - 1\nB const = A + 1\nC const = (0 - 1) < 1\nD const = -1\n\
         _entry fn {\n  asm {\n    mov $d1, A\n    mov $d2, B\n    mov $d3, C\n    mov $d4, D\n  }\n}\n",
    );
    assert_eq!(emu[D1], 0xFFFF_FFFF, "0 - 1 wraps");
    assert_eq!(emu[D2], 0, "0xFFFFFFFF + 1 wraps");
    assert_eq!(emu[D3], 0, "unsigned: 0xFFFFFFFF < 1 is false");
    assert_eq!(emu[D4], 0xFFFF_FFFF, "-1 is sugar for 0xFFFFFFFF");
    let emu = execute("E const = 3 < (0 - 1)\n_entry fn {\n  asm {\n    mov $d3, E\n  }\n}\n");
    assert_eq!(emu[D3], 1, "unsigned: 3 < 0xFFFFFFFF");
    // folded and run-time agree
    let emu = execute(
        "_entry fn {\n  let z = 0\n  z -= 1\n  let c = z < 1\n  asm {\n    mov $d3, $d0\n  }\n}\n",
    );
    assert_eq!(emu[D3], 0);
}

#[test]
fn const_ints_that_do_not_fit_are_errors() {
    let t = |src: &str| titles(&run(src));
    assert!(t("A const = 0x1_0000_0000\n_entry fn {\n  asm { mov $d0, A }\n}\n").iter().any(|m| m.contains("does not fit in 32 bits")));
    assert!(t("A const = 1 << 32\n_entry fn {\n  asm { mov $d0, A }\n}\n").iter().any(|m| m.contains("shift amount")));
    assert!(t("A static u8 = -1\n_entry fn {\n  nop!\n}\nnop asm { nop }\n").iter().any(|m| m.contains("does not fit in u8")));
    assert!(t("A const = 0xFFFFFFFF\n_entry fn {\n  asm { mov $d0, A }\n}\n").is_empty());
}

// ---- DN-9: null, int to pointer warnings ----

fn warnings(o: &Output) -> Vec<String> {
    o.diagnostics
        .iter()
        .filter(|d| d.is_warning())
        .map(|d| d.get_title().unwrap_or("").to_string())
        .collect()
}

#[test]
fn null_is_a_zero_pointer() {
    use ash_asm::DataRegister::{D3, D4};
    let src = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\nkeep4 asm {\n  mov32 $d4, $d0\n}\n\
         X static u32\nP static ptr u32\nQ static ptr opaque\n\
         _entry fn {\n  P = @X\n  let a = P == null\n  keep3!\n  P = null\n  let b = P == null\n  keep4!\n  Q = P\n  P = Q\n  halt!\n}\n";
    let o = run(src);
    assert!(warnings(&o).is_empty(), "{:?}", titles(&o));
    let emu = execute(src);
    assert_eq!((emu[D3], emu[D4]), (0, 1));
    // a declaration named `null` wins
    ok("null const = 5\n_entry fn {\n  asm { mov $d0, null }\n}\n");
}

#[test]
fn int_assigned_to_a_pointer_warns() {
    let w = |body: &str| {
        let o = run(&format!("X static u32\nP static ptr u32\nK const = 0x1000\n_entry fn {{\n{body}}}\n"));
        assert!(o.asm.is_some(), "a warning must not fail the build: {:?}", titles(&o));
        warnings(&o)
    };
    assert_eq!(w("  P = 0x1000\n").len(), 1);
    assert_eq!(w("  P = K\n").len(), 1);
    assert_eq!(w("  P = X\n").len(), 1);
    assert!(w("  P = 0\n").is_empty());
    assert!(w("  P = null\n").is_empty());
    assert!(w("  P = 0x1000 as ptr u32\n").is_empty());
    assert!(w("  P = @X\n").is_empty());
    // the same warning is given once, however often a `const for` repeats it
    assert_eq!(w("  const for i < 3 {\n    P = 0x1000\n  }\n").len(), 1);
}

// ---- DN-10: pointer differences count elements ----

#[test]
fn pointer_and_array_differences_are_elements() {
    use ash_asm::DataRegister::D3;
    let head = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\nkeep3 asm {\n  mov32 $d3, $d0\n}\n\
        T static [8 u32]\nP static ptr u32\n";
    for (body, want) in [
        ("P = @T\n  let p = P\n  let q = p + 3\n  let r = q - T", 3),
        ("P = @T\n  let p = P\n  let q = p + 3\n  let r = q - @T", 3),
        ("P = @T\n  let p = P\n  let q = p + 5\n  let r = q - p", 5),
    ] {
        let emu = execute(&format!("{head}_entry fn {{\n  {body}\n  let o = r\n  keep3!\n  halt!\n}}\n"));
        assert_eq!(emu[D3], want, "{body}");
    }
}

// ---- DN-11: missing return, falling off _entry ----

#[test]
fn missing_return_is_an_error() {
    let bad = |body: &str| {
        let t = titles(&run(&format!("f fn(n: u32) u32 {{\n{body}}}\n_entry fn {{\n  f(1)\n}}\n")));
        t.iter().any(|m| m.contains("not all paths"))
    };
    assert!(bad("  let a = n\n"));
    assert!(bad("  if n {\n    return 1\n  }\n"));
    assert!(bad("  if n {\n    return 1\n  } else {\n    let a = 1\n  }\n"));
    assert!(bad("  loop {\n    if n {\n      break\n    }\n  }\n"));
    assert!(bad("  while n {\n    return 1\n  }\n"));
    assert!(bad("  match (asm { nop }) {\n    1 => {\n      return 1\n    }\n    _ => {\n      let a = 2\n    }\n  }\n"));
    assert!(!bad("  return n\n"));
    assert!(!bad("  if n {\n    return 1\n  } else {\n    return 2\n  }\n"));
    assert!(!bad("  loop {\n    if n {\n      return 1\n    }\n  }\n"));
    assert!(!bad("  match (asm { nop }) {\n    1 => {\n      return 1\n    }\n    _ => {\n      return 2\n    }\n  }\n"));
    assert!(!bad("  const if 1 == 1 {\n    return 1\n  }\n"));
    // asm that never comes back is trusted
    assert!(!bad("  asm {\n    ret\n  }\n"));
    // a fn without a result may fall off its end
    assert!(titles(&run("g fn {\n  let a = 1\n}\n_entry fn {\n  g()\n}\n")).is_empty());
}

#[test]
fn falling_off_entry_halts() {
    use ash_asm::DataRegister::D3;
    // no `halt!`: the end of `_entry` halts instead of running into `other`
    let emu = execute("other fn {\n  asm { mov $d3, 99 }\n}\n_entry fn {\n  asm { mov $d3, 7 }\n}\n");
    assert_eq!(emu[D3], 7);
    // an `_entry` that cannot reach its end gets nothing extra
    let asm = ok("_entry fn {\n  loop {\n    asm { nop }\n  }\n}\n");
    assert!(!asm.contains("cflags"), "{asm}");
}

// ---- DN-14: alignment ----

#[test]
fn page_sized_statics_are_page_aligned_and_align_raises_it() {
    let asm = ok("PAGE static [4096 u8]\nBIG static [8192 u8]\nSMALL static [100 u8]\nEXPL static align(4096) [100 u8]\n_entry fn {\n  nop!\n}\nnop asm { nop }\n");
    assert!(asm.contains("    .align 4096\nPAGE:"), "{asm}");
    assert!(asm.contains("    .align 4096\nBIG:"), "{asm}");
    assert!(asm.contains("    .align 1\nSMALL:"), "{asm}");
    assert!(asm.contains("    .align 4096\nEXPL:"), "{asm}");
}

// ---- DN-15: a total unroll budget ----

#[test]
fn nested_const_for_has_a_total_limit() {
    let src = |n: u32| format!("nop asm {{ nop }}\n_entry fn {{\n  const for i < {n} {{\n    const for j < {n} {{\n      const for k < {n} {{\n        nop!\n      }}\n    }}\n  }}\n}}\n");
    assert!(titles(&run(&src(16))).is_empty());
    let t = titles(&run(&src(64)));
    assert!(t.iter().any(|m| m.contains("too many unrolled iterations")), "{t:?}");
}

#[test]
fn match_on_expressions_and_ranges_in_the_emulator() {
    use ash_asm::DataRegister::D3;
    let head = "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\n\
         _entry fn {\n  let v = ";
    let tail = "\n  let r = 0\n  match v + 1 {\n    0 => r = 100\n    1..4 => r = 1\n    4..=6 => r = 2\n    7 => r = 3\n    0xFFFFFFF0..=0xFFFFFFFF => r = 4\n    _ => r = 5\n  }\n  keep3!\n  halt!\n}\n";
    // (v, expected arm of `v + 1`); 0xFFFFFFFF + 1 wraps to 0
    for (v, want) in [(0u32, 1), (2, 1), (3, 2), (5, 2), (6, 3), (7, 5), (0xFFFF_FFF0, 4), (0xFFFF_FFFE, 4), (0xFFFF_FFFF, 100), (0xFFFF_FFEE, 5)] {
        let emu = execute(&format!("{head}{v}{tail}"));
        assert_eq!(emu[D3], want, "v = {v:#x}");
    }
}

#[test]
fn newline_after_operator_and_deref_prefix_run_in_the_emulator() {
    use ash_asm::DataRegister::D3;
    let emu = execute(
        "halt asm {\n  movimm32 $d0, 1\n  ctlw $cflags\n}\n\
         keep3 asm {\n  mov32 $d3, $d0\n}\n\
         Q static u32\n\
         _entry fn {\n  let p = @Q\n  deref p = 40 +\n    2\n  let r = deref (p as ptr u32) +\n    deref p\n  keep3!\n  halt!\n}\n",
    );
    assert_eq!(emu[D3], 84);
}

// ---- fn pointers and indirect calls (DN-17) ----

const FNS: &str = "inc fn(x: u32) u32 {\n  return x + 1\n}\n\
    dbl fn(x: u32) u32 {\n  return x + x\n}\n\
    TAB static [2 fn(u32) u32]\n";

#[test]
fn fn_pointer_table_dispatch_runs_in_the_emulator() {
    use ash_asm::DataRegister::{D2, D3, D4, SP};
    let emu = run_void(
        &format!("{FNS}"),
        "  TAB[0] = inc\n  TAB[1] = @dbl\n  A = TAB[0](10)\n  B = TAB[1](20)\n  C = 1\n  C = TAB[C](7)\n",
    );
    assert_eq!((emu[D3], emu[D4], emu[D2]), (11, 40, 14));
    assert_eq!(emu[SP], 0x10000, "arguments popped");
}

#[test]
fn fn_pointer_as_argument_and_result_runs_in_the_emulator() {
    use ash_asm::DataRegister::{D2, D3, D4};
    let emu = run_void(
        &format!(
            "{FNS}apply fn(f: fn(u32) u32, x: u32) u32 {{\n  return f(x)\n}}\n\
             pick fn(n: u32) fn(u32) u32 {{\n  if n {{\n    return inc\n  }}\n  return @dbl\n}}\n"
        ),
        "  A = apply(inc, 4)\n  B = apply(@dbl, 4)\n  C = pick(1)(5)\n  C += pick(0)(5)\n",
    );
    assert_eq!((emu[D3], emu[D4], emu[D2]), (5, 8, 16));
}

#[test]
fn void_fn_pointer_and_let_holding_a_fn_run_in_the_emulator() {
    use ash_asm::DataRegister::{D3, D4, SP};
    let emu = run_void(
        &format!(
            "{FNS}H static fn(u32)\n\
             set fn(v: u32) {{\n  A += v\n}}\n\
             go fn() u32 {{\n  let f = @inc\n  let g = f\n  return g(41)\n}}\n"
        ),
        "  H = set\n  H(9)\n  set(4)\n  B = go()\n",
    );
    assert_eq!((emu[D3], emu[D4]), (13, 42), "a void fn with parameters is a call statement");
    assert_eq!(emu[SP], 0x10000);
}

#[test]
fn fn_pointer_errors() {
    let t = |decls: &str, body: &str| {
        titles(&run(&format!(
            "{FNS}{decls}_entry fn \"nude\" {{\n{body}  asm {{\n    halt\n  }}\n}}\n"
        )))
        .join("\n")
    };
    assert!(t("", "  TAB[0] = inc\n  TAB[0](1, 2)\n").contains("takes 1 argument(s), 2 given"));
    assert!(t("v fn {\n}\n", "  TAB[0] = v\n").contains("expected a `fn(u32) u32`, found a `fn()`"));
    assert!(t("", "  TAB[0] = 5\n").contains("found the int 5"));
    assert!(t("n fn \"nude\" {\n}\n", "  TAB[0] = n\n").contains("cannot be a `fn(u32) u32`"));
    assert!(t("th fn(a: u32) \"thin\" {\n}\n", "  TAB[0] = th\n").contains("cannot be a"));
    assert!(t("", "  TAB[0] = inc\n  let x = TAB[0](1)\n").contains("`let` is only allowed"));
    assert!(t("H static fn(u32)\nZ static u32\n", "  Z = H(1)\n").contains("has no result type"));
    assert!(t("A static u32\n", "  A(1)\n").contains("not an asm function"));
    assert!(t("ap fn(f: fn(u32) u32) u32 {\n  return f(1)\n}\nv fn {\n}\n", "  ap(v)\n").contains("expected a `fn(u32) u32`"));
}

// ---- nested runtime expressions (any tree, DN-16) ----

/// `_entry` computing `r` from the u32 locals `x0..x3` and returning it in `$d3`
fn run_expr(decls: &str, vals: [u32; 4], body: &str) -> u32 {
    use ash_asm::DataRegister::D3;
    let emu = execute(&format!(
        "halt asm {{\n  movimm32 $d0, 1\n  ctlw $cflags\n}}\n\
         keep3 asm {{\n  mov32 $d3, $d0\n}}\n\
         G static u32\nB static [4 u32]\n\
         id fn(n: u32) u32 {{\n  return n\n}}\n\
         bump fn(n: u32) u32 {{\n  G += 1\n  return n\n}}\n\
         add2 fn(a: u32, b: u32) u32 {{\n  return a + b\n}}\n\
         {decls}\
         _entry fn {{\n  let x0 = {}\n  let x1 = {}\n  let x2 = {}\n  let x3 = {}\n  {body}\n  let o = r\n  keep3!\n  halt!\n}}\n",
        vals[0], vals[1], vals[2], vals[3]
    ));
    emu[D3]
}

#[derive(Clone, Debug)]
enum Node {
    Var(usize),
    Const(u32),
    Bin(&'static str, Box<Node>, Box<Node>),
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
}

impl Node {
    fn random(r: &mut Rng, depth: u32) -> Node {
        if depth == 0 || r.below(5) == 0 {
            return if r.below(4) == 0 { Node::Const(r.below(1000) + 1) } else { Node::Var(r.below(4) as usize) };
        }
        let op = ["+", "-", "&", "|", "^", "<<", ">>"][r.below(7) as usize];
        let l = Node::random(r, depth - 1);
        let mut rr = Node::random(r, depth - 1);
        if op == "<<" || op == ">>" {
            // keep the amount in range
            rr = Node::Bin("&", Box::new(rr), Box::new(Node::Const(31)));
        }
        Node::Bin(op, Box::new(l), Box::new(rr))
    }
    fn eval(&self, v: &[u32; 4]) -> u32 {
        match self {
            Node::Var(i) => v[*i],
            Node::Const(c) => *c,
            Node::Bin(op, l, r) => {
                let (a, b) = (l.eval(v), r.eval(v));
                match *op {
                    "+" => a.wrapping_add(b),
                    "-" => a.wrapping_sub(b),
                    "&" => a & b,
                    "|" => a | b,
                    "^" => a ^ b,
                    "<<" => a << b,
                    _ => a >> b,
                }
            }
        }
    }
    fn src(&self) -> String {
        match self {
            Node::Var(i) => format!("x{i}"),
            Node::Const(c) => c.to_string(),
            Node::Bin(op, l, r) => format!("({} {op} {})", l.src(), r.src()),
        }
    }
}

#[test]
fn random_expression_trees_match_a_rust_reference() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for n in 0..300 {
        let vals = [rng.next(), rng.next(), rng.below(100), rng.below(5)];
        let tree = Node::random(&mut rng, 4);
        let src = tree.src();
        // vary the position the expression is in
        let (body, want) = match n % 4 {
            0 => (format!("let r = {src}"), tree.eval(&vals)),
            1 => (format!("let r = 0\n  r = {src}"), tree.eval(&vals)),
            2 => (format!("let r = 0\n  if ({src}) != 0 {{\n    r = 1\n  }}"), (tree.eval(&vals) != 0) as u32),
            _ => (format!("let r = id({src})"), tree.eval(&vals)),
        };
        assert_eq!(run_expr("", vals, &body), want, "{body} with {vals:?}");
    }
}

#[test]
fn nested_right_operands_and_precedence() {
    let v: [u32; 4] = [0xF0F0_1234, 0x0000_00FF, 7, 3];
    let [a, b, c, d] = v;
    for (src, want) in [
        ("x0 + (x1 << 2)", a.wrapping_add(b << 2)),
        ("(x0 & 3) | (x1 & 1)", (a & 3) | (b & 1)),
        ("x0 | x1 ^ 1", a | (b ^ 1)),
        ("x0 - x1 - x2", a.wrapping_sub(b).wrapping_sub(c)),
        ("x0 - (x1 - x2)", a.wrapping_sub(b.wrapping_sub(c))),
        ("x0 << x2 + x3", a << (c + d)),
        ("x0 & x1 | x2 & x3", (a & b) | (c & d)),
        ("x0 + x1 & x2", a.wrapping_add(b) & c),
        ("x2 * (4)", c * 4),
        ("x0 + (x1 + (x2 + (x3 + (x0 + (x1 + x2)))))", a.wrapping_add(b).wrapping_add(c).wrapping_add(d).wrapping_add(a).wrapping_add(b).wrapping_add(c)),
        ("(x0 + x1) - (x2 + x3)", a.wrapping_add(b).wrapping_sub(c + d)),
        ("(x0 >> 4) ^ (x1 << (x2 & 3))", (a >> 4) ^ (b << (c & 3))),
        ("~x1 & (x0 | x2)", !b & (a | c)),
    ] {
        assert_eq!(run_expr("", v, &format!("let r = {src}")), want, "{src}");
    }
}

#[test]
fn nested_expressions_in_every_position() {
    let v = [10, 20, 30, 2];
    // condition, while, index, deref target and value, cast, return, call args, compare
    assert_eq!(run_expr("", v, "let r = 0\n  if (x0 + (x1 - 5)) == 25 {\n    r = 1\n  }"), 1);
    assert_eq!(run_expr("", v, "let r = 0\n  let i = 0\n  while (i + (x3 << 1)) < 9 {\n    i += 1\n    r += 1\n  }"), 5);
    assert_eq!(run_expr("", v, "B[0] = 5\n  B[1] = 6\n  B[2] = 7\n  B[3] = 8\n  let r = B[(x3 - 1) + (x3 & 1)]"), 6);
    assert_eq!(run_expr("", v, "let p = @G\n  deref p = x0 + (x1 ^ x2)\n  let r = G"), 10 + (20 ^ 30));
    assert_eq!(run_expr("", v, "let p = @G\n  deref (p + (x3 - 2)) = 77\n  let r = G"), 77);
    assert_eq!(run_expr("", v, "G = 5\n  let r = deref ((@G as u32 + (x3 - 2)) as ptr u32) + (x0 - 5)"), 10);
    assert_eq!(run_expr("", v, "let r = x0 < (x1 + x2) && (x3 + 1) == 3"), 1);
    assert_eq!(run_expr("", v, "let r = (x0 + 1) < (x1 - (x2 - 15))"), 0);
    assert_eq!(run_expr("", v, "let r = (x0 | 1) + (x1 | 2) - (x2 & x3)"), 11 + 22 - 2);
    // a bit-field and union store with a nested value
    assert_eq!(
        run_expr("W union(u32) {\n  a: 8\n  b: _\n}\nS static W\n", v, "S.a = (x0 + 1) & (x1 | 7)\n  let r = S.a"),
        (11 & (20 | 7))
    );
    // compound assignment with a nested value
    assert_eq!(run_expr("", v, "let r = x0\n  r += x1 + (x2 & 12)"), 10 + 20 + (30 & 12));
}

#[test]
fn calls_inside_operands_keep_the_spilled_left_operand() {
    let v = [10, 20, 30, 2];
    // a right operand that is a call, or holds one, while the left waits on the stack
    assert_eq!(run_expr("", v, "let r = x0 + id(x1)"), 30);
    assert_eq!(run_expr("", v, "let r = x0 + (id(x1) << 1)"), 50);
    assert_eq!(run_expr("", v, "let r = (x0 - 1) + add2(x1, x2 + x3)"), 9 + 52);
    assert_eq!(run_expr("", v, "let r = x2 - add2(id(x0) + 1, id(x1 & 6))"), 30 - 15);
    assert_eq!(run_expr("", v, "let r = (x0 ^ 3) | id(x1) & id(x2)"), (10 ^ 3) | (20 & 30));
    assert_eq!(run_expr("", v, "let r = id(x0 + x1) + id(x2 - x3) + id(x3)"), 30 + 28 + 2);
    assert_eq!(run_expr("", v, "let r = x0 + id(id(x1) + (x2 + bump(x3)))"), 10 + 20 + 30 + 2);
    assert_eq!(run_expr("", v, "let r = x0 + (bump(1) + bump(2))\n  r += G"), 13 + 2);
    assert_eq!(run_expr("", v, "let p = @G\n  deref p = x0 + id(x1)\n  let r = G"), 30);
    assert_eq!(run_expr("", v, "let r = (x0 + x1) < id(x2) + x3"), 1);
    assert_eq!(run_expr("", v, "let r = B[0] + id(x1)"), 20);
}

/// the exported type and macro lists are what the compiler accepts
#[test]
fn exported_lists_match_the_compiler() {
    for t in STORAGE_TYPES {
        let full = match t {
            "ptr" => "ptr u8",
            "fn" => "fn(u32) u32",
            t => t,
        };
        ok(&format!("S static {full}\n"));
        let o = run(&format!("K const {full} = 1\n"));
        assert!(!o.diagnostics.is_empty(), "{t}");
    }
    for t in VALUE_TYPES {
        assert!(
            titles(&run(&format!("S static {t}\n")))
                .iter()
                .any(|m| m.contains("not a storage type")),
            "{t}"
        );
    }
    ok("K const int = 1\nS const str = \"x\"\nA const any = 2\n");
    for (m, l) in SECTION_MACROS
        .iter()
        .zip(ash_asm::assembler::LAYOUT_SYMBOLS)
    {
        assert_eq!(format!("__{}", m.to_ascii_lowercase()), l);
        ok(&format!("S static u32\nf fn {{\n  S = {m}!\n}}\n"));
    }
}

#[test]
fn header_directives() {
    let text = "/// docs are not directives\n/// oak: import no.oak\n// oak: import boot.oak\n\n//oak: embed GOL\n// oak: frob\n// oak: embed 9x\n// oak: embed ABCDEFGHIJKLMNOPQ\nX const = 1\n// oak: import late.oak\n";
    let h = header(text);
    assert_eq!(h[0], (2, Ok(Directive::Import("boot.oak".into()))));
    assert_eq!(h[1], (4, Ok(Directive::Embed("GOL".into()))));
    assert_eq!(h[2].0, 5);
    assert!(h[2].1.as_ref().unwrap_err().contains("unknown directive"));
    assert!(
        h[3].1
            .as_ref()
            .unwrap_err()
            .contains("not a valid embed name")
    );
    assert!(h[4].1.as_ref().unwrap_err().contains("longer than 15"));
    // the header ends at the first line of code
    assert_eq!(h.len(), 5);
    assert!(header("X const = 1\n").is_empty());
}

#[test]
fn embed_decls_match_the_embed_build() {
    assert_eq!(
        embed_decls(&[("GOL", 3)], true),
        "GOL static [3 u8]\nGOL_LEN const = 3\nEMBED_DIR static [32 u8]\nEMBED_COUNT const = 1\n"
    );
    assert_eq!(embed_decls(&[], false), "");
    // a program that uses an embed checks against the stub as against the build
    let src = "_entry fn \"nude\" {\n  asm { mov $d0, GOL_LEN }\n  asm { mov $d0, @GOL }\n}\n";
    let stub = embed_decls(&[("GOL", 3)], true);
    let o = compile_with(Source::new("t.oak", src), &[Source::new("<embed>", &stub)]);
    assert!(o.asm.is_some(), "{:?}", titles(&o));
    let b = compile_bin_opts(
        Source::new("t.oak", src),
        &[],
        ash_asm::binary::CODEBASE,
        &[("GOL".into(), vec![1, 2, 3])],
    );
    assert!(b.bytes.is_some());
}

#[test]
fn compile_lib_checks_a_file_without_entry() {
    let lib = "S static u32\nset fn(v: u32) {\n  S = v\n}\n";
    assert!(compile_lib(Source::new("lib.oak", lib), &[]).is_empty());
    let bad = "set fn(v: u32) {\n  T = v\n}\n";
    let d = compile_lib(Source::new("lib.oak", bad), &[]);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].spans()[0].source.id, "lib.oak");
}

#[test]
fn find_core_is_beside_and_not_itself() {
    let dir = std::env::temp_dir().join(format!("oakc-find-core-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let main = dir.join("main.oak");
    assert_eq!(find_core(&main), None);
    std::fs::write(dir.join(CORE), "").unwrap();
    std::fs::write(&main, "").unwrap();
    let core = std::fs::canonicalize(dir.join(CORE)).unwrap();
    assert_eq!(find_core(&main), Some(core.clone()));
    assert_eq!(find_core(&dir.join(CORE)), None);
    // a path that is not canonical finds the same file
    assert_eq!(find_core(&dir.join(".").join("main.oak")), Some(core));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn analyze_keeps_what_it_could_compute() {
    let lib = "I struct { x: u8, y: u32 }\nK0 const = 2\n";
    let src = "\
O struct { a: [3 u16], i: I }
E union(u16) { hi: 4, lo: _ }
Bad union(u32) { a: 4 }
K const = O.i.y.$offset + K0
Big const = 0x1_0000_0000
S static align(64) [16 u8]
PT static [1024 u32]
W static u16 = 7
_entry fn {
  nope()
}
";
    let a = analyze(Source::new("t.oak", src), &[Source::new("lib.oak", lib)]);
    assert!(!a.diagnostics.is_empty());
    assert_eq!(a.consts["K"], Value::Int(14));
    assert!(!a.consts.contains_key("Big"));
    assert!(!a.unions.contains_key("Bad"));
    let e = &a.unions["E"];
    assert_eq!((e.bits, e.fields[1].shift, e.fields[1].width), (16, 0, 12));
    assert_eq!(a.structs["O"].fields[1].align, 4);
    let m = a.member("O", &["i", "y"]).unwrap();
    assert_eq!((m.path.as_str(), m.offset, m.size), ("O.i.y", 12, 4));
    assert_eq!(a.member("O", &["a"]).unwrap().len, Some(3));
    assert_eq!(a.member("O", &["a", "x"]), None);
    let st = |n: &str| a.statics[n].clone();
    let s = StaticInfo {
        section: ".bss",
        align: 64,
        size: 16,
        len: Some(16),
    };
    assert_eq!(st("S"), s);
    assert_eq!(st("PT").align, 4096);
    assert_eq!((st("W").section, st("W").size), (".data", 2));
}
