//! oak -> ash assembly text.
//!
//! This stage does everything that happens at compile time: constants are
//! evaluated, `asm` functions are expanded at their call sites (with
//! `if v: Type` selecting branches and `report` raising errors), and the
//! surviving instructions are printed. Encoding to bytes is the assembler's
//! job, not done here.
//!
//! Output looks like:
//!
//! ```text
//! _entry:
//!     debug
//! ```

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use ash_asm::lang::*;
use ash_asm::{ControlRegister, DataRegister, INSTRUCTIONS, OperandType};
use chisel::{Diagnostic, Source, Span, Spanned};

pub struct Output {
    /// the assembly text; `None` if any error was reported (warnings, see
    /// [`Diagnostic::is_warning`], do not count)
    pub asm: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
}

/// the text of the `.data` and `.bss` sections
struct Statics {
    data: String,
    bss: String,
}

impl Statics {
    fn to_asm(&self) -> String {
        let mut out = String::new();
        if !self.data.is_empty() {
            out.push_str(".data\n");
            out.push_str(&self.data);
        }
        if !self.bss.is_empty() {
            out.push_str(".bss\n");
            out.push_str(&self.bss);
        }
        out
    }
}

/// The section-boundary macros (`TEXT_START!`, ...), in the order of the
/// assembler's [`LAYOUT_SYMBOLS`](ash_asm::assembler::LAYOUT_SYMBOLS), which
/// they stand for.
pub const SECTION_MACROS: [&str; 7] = [
    "TEXT_START",
    "TEXT_END",
    "DATA_START",
    "DATA_END",
    "BSS_START",
    "BSS_END",
    "IMAGE_END",
];

/// the label a section-boundary macro (`TEXT_START!`, ...) stands for
fn section_label(name: &str) -> Option<&'static str> {
    let i = SECTION_MACROS.iter().position(|m| *m == name)?;
    Some(ash_asm::assembler::LAYOUT_SYMBOLS[i])
}

/// The types of compile-time values: `const` values and `asm` parameters.
pub const VALUE_TYPES: [&str; 7] = ["int", "str", "reg", "ctl", "mem", "addr", "any"];

/// The builtin storage types: what a static, a field, a `let`, a parameter,
/// an `as` cast or a pointer can hold (besides unions and structs).
pub const STORAGE_TYPES: [&str; 5] = ["u8", "u16", "u32", "ptr", "fn"];

pub fn compile(source: Rc<Source>) -> Output {
    compile_with(source, &[])
}

/// The name of the file every program implicitly imports.
pub const CORE: &str = "core.oak";

/// Compile `source` with `imports` (e.g. `core.oak`) in scope. Imported
/// declarations come first and share one namespace with the program's.
pub fn compile_with(source: Rc<Source>, imports: &[Rc<Source>]) -> Output {
    compile_inner(source, imports, false).0
}

/// where a `__lnN` marker label came from: (source file, line, enclosing fn)
type Mark = (String, usize, String);

/// `imports` then `source`, parsed into one file, and the parse diagnostics.
/// Declarations that failed to parse are kept but marked `errored`, so the
/// rest is still checked and references to them are not diagnosed.
fn parse_all(source: Rc<Source>, imports: &[Rc<Source>]) -> (File, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let mut decls = Vec::new();
    for s in imports {
        let parsed = parse_file(s.clone());
        diagnostics.extend(parsed.diagnostics);
        decls.extend(parsed.file.decls);
    }
    let parsed = parse_file(source);
    diagnostics.extend(parsed.diagnostics);
    decls.extend(parsed.file.decls);
    let file = File {
        source: parsed.file.source,
        decls,
    };
    (file, diagnostics)
}

fn compile_inner(source: Rc<Source>, imports: &[Rc<Source>], map: bool) -> (Output, Vec<Mark>) {
    let (file, mut diagnostics) = parse_all(source, imports);
    let parse_errors = !diagnostics.is_empty();
    let mut c = Compiler::new(&file);
    c.map = map;
    let asm = c.run();
    diagnostics.extend(c.diags);
    let marks = std::mem::take(&mut c.marks);
    (
        Output {
            asm: (!parse_errors && diagnostics.iter().all(|d| d.is_warning())).then_some(asm),
            diagnostics,
        },
        marks,
    )
}

/// What the compiler knows about a program, for tools such as the language
/// server: see [`analyze`]. Names are those of `source` and its imports
/// together; a declaration with an error in it (or in what it uses) is left
/// out of its map.
#[derive(Clone, Debug, Default)]
pub struct Analysis {
    /// every error and warning, as [`compile_with`] gives them
    pub diagnostics: Vec<Diagnostic>,
    /// the value of each `const`
    pub consts: HashMap<String, Value>,
    pub unions: HashMap<String, UnionInfo>,
    pub structs: HashMap<String, StructInfo>,
    /// where each static is placed
    pub statics: HashMap<String, StaticInfo>,
}

/// where a static is placed
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticInfo {
    /// `.data` (it has an initializer) or `.bss`
    pub section: &'static str,
    /// bytes; `align(N)` and the page rule for whole-page arrays included
    pub align: u32,
    /// bytes, all of an array if it is one
    pub size: u32,
    /// the element count of an array
    pub len: Option<u32>,
}

impl Analysis {
    /// `ty.a.b...`: the field reached by `path` from the struct `ty`, as the
    /// compiler folds `ty.a.b.$offset`
    pub fn member(&self, ty: &str, path: &[&str]) -> Option<Member> {
        let mut m = Member {
            path: ty.to_string(),
            offset: 0,
            size: self.structs.get(ty)?.size,
            ty: ty.to_string(),
            len: None,
        };
        for name in path {
            if m.len.is_some() {
                return None;
            }
            let f = self
                .structs
                .get(&m.ty)?
                .fields
                .iter()
                .find(|f| f.name == *name)?;
            m = m.child(f);
        }
        Some(m)
    }
}

/// Check `source` with `imports` in scope like [`compile_lib`] (no `_entry`
/// is required) and return what was computed on the way: const values,
/// union and struct layouts, static placement. It works on a program with
/// errors too: whatever could be computed is there.
pub fn analyze(source: Rc<Source>, imports: &[Rc<Source>]) -> Analysis {
    let (file, mut diagnostics) = parse_all(source, imports);
    let mut c = Compiler::new(&file);
    c.run();
    diagnostics.append(&mut c.diags);
    fn flat<T>(m: HashMap<String, Option<T>>) -> HashMap<String, T> {
        m.into_iter().filter_map(|(k, v)| Some((k, v?))).collect()
    }
    Analysis {
        diagnostics,
        consts: flat(std::mem::take(&mut c.consts)),
        unions: flat(std::mem::take(&mut c.unions)),
        structs: flat(std::mem::take(&mut c.structs)),
        statics: std::mem::take(&mut c.placed),
    }
}

pub struct MapOutput {
    pub bin: BinOutput,
    /// the source map (see [`MAP_HEADER`]); `None` if the binary failed to build
    pub map: Option<String>,
}

/// First line of a source map file. The rest is tab separated:
/// `text_end <TAB> 0xADDR`, then one line per statement, in address order:
/// `0xADDR <TAB> file <TAB> line <TAB> fn`. A statement's code runs from its
/// address to the next entry's (or `text_end`). The same line may appear at
/// several addresses (`const for` unrolling); at one address the last entry
/// is the innermost statement.
pub const MAP_HEADER: &str = "oakmap 1";

/// like [`compile_bin_with`], also producing the source map
pub fn compile_bin_map(source: Rc<Source>, imports: &[Rc<Source>]) -> MapOutput {
    use ash_asm::assembler::{ENTRY_LABEL, assemble_sections};
    let (Output { asm, mut diagnostics }, marks) = compile_inner(source, imports, true);
    let fail = |diagnostics| MapOutput {
        bin: BinOutput { bytes: None, diagnostics },
        map: None,
    };
    let Some(asm) = asm else {
        return fail(diagnostics);
    };
    if !asm.starts_with(&format!("{ENTRY}:")) {
        diagnostics
            .push(Diagnostic::new().title(format!("no `{ENTRY}` function to start execution in")));
        return fail(diagnostics);
    }
    let assembled = match assemble_sections(
        Source::new("<oakc output>", &asm),
        ash_asm::binary::CODEBASE,
    ) {
        Ok(a) => a,
        Err(d) => {
            diagnostics.extend(d);
            return fail(diagnostics);
        }
    };
    let ash_asm::assembler::Assembled { mut binary, labels } = assembled;
    if let Some(&entry) = labels.get(ENTRY_LABEL) {
        binary.entry = entry;
    }
    let bytes = binary
        .validate()
        .and_then(|_| binary.encode())
        .map_err(|e| diagnostics.push(Diagnostic::new().title(e.to_string())));
    let Ok(bytes) = bytes else {
        return fail(diagnostics);
    };
    let mut entries: Vec<(u32, &Mark)> = marks
        .iter()
        .enumerate()
        .filter_map(|(i, m)| Some((*labels.get(&format!("{MARK}{i}"))?, m)))
        .collect();
    entries.sort_by_key(|e| e.0); // stable: emission order within an address
    let mut map = format!("{MAP_HEADER}\ntext_end\t{:#x}\n", labels["__text_end"]);
    for (addr, (file, line, func)) in entries {
        map.push_str(&format!("{addr:#x}\t{file}\t{line}\t{func}\n"));
    }
    MapOutput {
        bin: BinOutput { bytes: Some(bytes), diagnostics },
        map: Some(map),
    }
}

/// prefix of the marker labels emitted before statements when a map is wanted
const MARK: &str = "__ln";

pub struct BinOutput {
    /// an encoded ash binary (see `docs/binary.md`); `None` if any error was reported
    pub bytes: Option<Vec<u8>>,
    pub diagnostics: Vec<Diagnostic>,
}

/// compile and assemble; requires an `_entry` function
pub fn compile_bin(source: Rc<Source>) -> BinOutput {
    compile_bin_with(source, &[])
}

/// like [`compile_bin`], with `imports` in scope
pub fn compile_bin_with(source: Rc<Source>, imports: &[Rc<Source>]) -> BinOutput {
    compile_bin_inner(source, imports, ash_asm::binary::CODEBASE, &[], false)
}

/// like [`compile_bin_with`], loaded at `base` instead of the default codebase,
/// and with `embeds`: `(NAME, bytes)` pairs. Each becomes a `NAME static [N u8]`
/// in `.data` holding `bytes` (page aligned), and a const `NAME_LEN` = N, both
/// visible to the program. The program also sees the embeds as a directory:
/// `EMBED_COUNT` (a const) and `EMBED_DIR static [..]`, 32 bytes per embed in
/// order: the name (at most 15 bytes, NUL padded to 16), the address of the
/// bytes (a word), their length (a word) and 8 bytes of padding. With no
/// embeds `EMBED_COUNT` is 0.
pub fn compile_bin_opts(
    source: Rc<Source>,
    imports: &[Rc<Source>],
    base: u32,
    embeds: &[(String, Vec<u8>)],
) -> BinOutput {
    compile_bin_inner(source, imports, base, embeds, true)
}

/// The declarations [`compile_bin_opts`] (`oakc --embed`) adds for `embeds`,
/// `(NAME, length)` pairs: `NAME static [N u8]` and `NAME_LEN const = N` per
/// embed, and with `directory` also `EMBED_DIR` and `EMBED_COUNT`.
pub fn embed_decls(embeds: &[(&str, usize)], directory: bool) -> String {
    let mut decls: String = embeds
        .iter()
        .map(|(n, len)| format!("{n} static [{len} u8]\n{n}_LEN const = {len}\n"))
        .collect();
    if directory {
        decls.push_str(&format!(
            "EMBED_DIR static [{} u8]\nEMBED_COUNT const = {}\n",
            (embeds.len() * 32).max(32),
            embeds.len()
        ));
    }
    decls
}

/// Check a library: a file with no `_entry` of its own, like `core.oak` or a
/// file other programs `--import`, with `imports` in scope. Only the
/// diagnostics are returned; nothing is required of the file beyond being
/// valid oak.
pub fn compile_lib(source: Rc<Source>, imports: &[Rc<Source>]) -> Vec<Diagnostic> {
    compile_inner(source, imports, false).0.diagnostics
}

/// The [`CORE`] file beside `path`, canonicalized: what `oakc` imports
/// implicitly. `None` if there is none, or if `path` is that file.
pub fn find_core(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let core = std::fs::canonicalize(path.with_file_name(CORE)).ok()?;
    let this = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    (core != this).then_some(core)
}

/// One directive of a file's header, see [`header`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Directive {
    /// `// oak: import <path>`: compile the file at `path` (relative to this
    /// file) with this one, like `oakc --import`
    Import(String),
    /// `// oak: embed <NAME>`: the build embeds bytes as `NAME`, like
    /// `oakc --embed NAME=FILE`
    Embed(String),
}

/// The directives in the header of `text`, with their 0-based lines. The
/// header is the run of blank and `//` comment lines the file starts with; a
/// directive is a `// oak: ...` line in it (`///` doc comments are not). A
/// malformed `// oak:` line comes as an error message. The `oakc` command
/// line ignores headers: tools such as the language server read them.
pub fn header(text: &str) -> Vec<(usize, Result<Directive, String>)> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(rest) = line.strip_prefix("//") else {
            break;
        };
        if rest.starts_with('/') {
            continue;
        }
        let Some(d) = rest.trim_start().strip_prefix("oak:") else {
            continue;
        };
        let d = d.trim();
        let ident = |s: &str| {
            s.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        let r = match d.split_once(char::is_whitespace) {
            Some(("import", p)) => Ok(Directive::Import(p.trim().to_string())),
            Some(("embed", n)) if !ident(n.trim()) => {
                Err(format!("`{}` is not a valid embed name", n.trim()))
            }
            Some(("embed", n)) if n.trim().len() > 15 => {
                Err(format!("embed name `{}` is longer than 15 bytes", n.trim()))
            }
            Some(("embed", n)) => Ok(Directive::Embed(n.trim().to_string())),
            _ => Err(format!(
                "unknown directive `{d}`: expected `// oak: import <path>` or `// oak: embed <NAME>`"
            )),
        };
        out.push((i, r));
    }
    out
}

fn compile_bin_inner(
    source: Rc<Source>,
    imports: &[Rc<Source>],
    base: u32,
    embeds: &[(String, Vec<u8>)],
    directory: bool,
) -> BinOutput {
    use ash_asm::assembler::{ENTRY_LABEL, assemble_sections};
    let mut imports = imports.to_vec();
    let sizes: Vec<(&str, usize)> = embeds.iter().map(|(n, b)| (n.as_str(), b.len())).collect();
    let decls = embed_decls(&sizes, directory);
    if !decls.is_empty() {
        imports.push(Source::new("<embed>", &decls));
    }
    let Output {
        asm,
        mut diagnostics,
    } = compile_with(source, &imports);
    let fail = |diagnostics| BinOutput {
        bytes: None,
        diagnostics,
    };
    let Some(mut asm) = asm else {
        return fail(diagnostics);
    };
    if !asm.starts_with(&format!("{ENTRY}:")) {
        diagnostics
            .push(Diagnostic::new().title(format!("no `{ENTRY}` function to start execution in")));
        return fail(diagnostics);
    }
    if let Some((name, _)) = embeds.iter().find(|(n, _)| n.len() > 15) {
        diagnostics.push(Diagnostic::new().title(format!(
            "embed name `{name}` is longer than 15 bytes"
        )));
        return fail(diagnostics);
    }
    for (name, bytes) in embeds {
        asm = embed_bytes(asm, name, bytes);
    }
    if directory && !embeds.is_empty() {
        asm = embed_dir(asm, embeds);
    }
    let assembled = match assemble_sections(Source::new("<oakc output>", &asm), base) {
        Ok(a) => a,
        Err(d) => {
            diagnostics.extend(d);
            return fail(diagnostics);
        }
    };
    let ash_asm::assembler::Assembled { mut binary, labels } = assembled;
    if let Some(&entry) = labels.get(ENTRY_LABEL) {
        binary.entry = entry;
    }
    match binary.validate().and_then(|_| binary.encode()) {
        Ok(bytes) => BinOutput {
            bytes: Some(bytes),
            diagnostics,
        },
        Err(e) => {
            diagnostics.push(Diagnostic::new().title(e.to_string()));
            fail(diagnostics)
        }
    }
}

/// replace the `.bss` space of `EMBED_DIR` with the directory of `embeds`
fn embed_dir(asm: String, embeds: &[(String, Vec<u8>)]) -> String {
    let size = embeds.len() * 32;
    let label = format!("\nEMBED_DIR:\n    .zero {size}\n");
    let Some(at) = asm.find(&label) else {
        return asm;
    };
    let start = asm[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut out = format!("{}{}", &asm[..start], &asm[at + label.len()..]);
    out.push_str(".data\n    .align 4\nEMBED_DIR:\n");
    for (name, bytes) in embeds {
        let mut padded = name.as_bytes().to_vec();
        padded.resize(16, 0);
        let line: Vec<String> = padded.iter().map(|b| b.to_string()).collect();
        out.push_str(&format!("    .byte {}\n", line.join(", ")));
        out.push_str(&format!("    .word {name}\n    .word {}\n    .zero 8\n", bytes.len()));
    }
    out
}

/// move the zero filled `.bss` space of the static `name` into `.data`, holding `bytes`
fn embed_bytes(asm: String, name: &str, bytes: &[u8]) -> String {
    let label = format!("\n{name}:\n    .zero {}\n", bytes.len());
    let Some(at) = asm.find(&label) else {
        return asm;
    };
    // drop the `.align` line before the label too
    let start = asm[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut out = format!("{}{}", &asm[..start], &asm[at + label.len()..]);
    let mut data = format!(".data\n    .align 4096\n{name}:\n");
    for chunk in bytes.chunks(16) {
        let line: Vec<String> = chunk.iter().map(|b| b.to_string()).collect();
        data.push_str(&format!("    .byte {}\n", line.join(", ")));
    }
    // `.data` and `.bss` may be written in several runs; the assembler keeps appending
    out.push_str(&data);
    out
}

/// a compile-time value
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i128),
    Str(String),
    Reg(String),
    /// a control register, `$cdir`
    Ctl(String),
    /// `[reg]`
    Mem(Box<Value>),
    /// the address of a static plus a byte offset, known once the program is laid out
    Addr(String, i128),
    /// a link-time expression the assembler evaluates once labels have
    /// addresses, as parenthesised assembler operand text: `(T >> 12)`
    Link(String),
    /// a union declaration, `PageEntry`; its layout is looked up by name
    Union(String),
    /// one field of a union, `PageEntry.present`
    Field(String, String),
    /// a struct declaration, `ProcessControlBlock`; its layout is looked up by name
    Struct(String),
    /// a field of a struct, `ProcessControlBlock.sp`: where it sits in the struct
    Member(Member),
}

/// a field of a struct, reached by `Struct.a.b`
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    /// how it is written, `Struct.a.b`
    pub path: String,
    /// bytes from the start of the outermost struct
    pub offset: u32,
    /// bytes, all of an array if it is one
    pub size: u32,
    /// the field's type, an element type if it is an array
    pub ty: String,
    pub len: Option<u32>,
}

impl Member {
    /// `self.f`, where `f` is a field of the struct `self` is
    fn child(&self, f: &MemberInfo) -> Member {
        Member {
            path: format!("{}.{}", self.path, f.name),
            offset: self.offset + f.offset,
            size: f.size,
            ty: f.ty.clone(),
            len: f.len,
        }
    }
}

impl Value {
    /// what to add to "expected a compile-time int, found X" for an address
    fn link_note(&self) -> &'static str {
        match self {
            Value::Addr(..) | Value::Link(_) => ": a link-time value is not a compile-time constant",
            _ => "",
        }
    }

    /// the name of the value's type, as in error messages: `int`, `str`, ...
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Int(_) => "int",
            Value::Str(_) => "str",
            Value::Reg(_) => "reg",
            Value::Ctl(_) => "ctl",
            Value::Mem(_) => "mem",
            Value::Addr(..) => "addr",
            Value::Link(_) => "link-time value",
            Value::Union(_) => "union",
            Value::Field(..) => "field",
            Value::Struct(_) => "struct",
            Value::Member(_) => "member",
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(i) => write!(f, "{i}"),
            Value::Str(s) => write!(f, "{s:?}"),
            Value::Reg(r) | Value::Ctl(r) => write!(f, "${r}"),
            Value::Mem(v) => write!(f, "[{v}]"),
            Value::Addr(label, 0) => f.write_str(label),
            Value::Addr(label, off) if *off < 0 => write!(f, "{label} - {}", -off),
            Value::Addr(label, off) => write!(f, "{label} + {off}"),
            Value::Link(text) => f.write_str(text),
            Value::Union(u) => f.write_str(u),
            Value::Field(u, field) => write!(f, "{u}.{field}"),
            Value::Struct(s) => f.write_str(s),
            Value::Member(m) => f.write_str(&m.path),
        }
    }
}

/// the computed layout of a `union`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnionInfo {
    pub bits: u32,
    /// from the most significant bit down
    pub fields: Vec<FieldInfo>,
}

/// one field of a union
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldInfo {
    pub name: String,
    /// distance of the field's lowest bit from bit 0
    pub shift: u32,
    pub width: u32,
}

impl UnionInfo {
    /// size in bytes, the width of the subtype rounded up
    pub fn size(&self) -> u32 {
        self.bits / 8
    }
}

/// the type of a place, see `place_ty`
struct PlaceTy {
    ty: String,
    pointee: Option<String>,
    array: bool,
}

/// the target of `expr as T`
#[derive(Clone, Debug)]
enum CastTo {
    /// `ptr T` (the pointee is checked, then forgotten)
    Ptr(()),
    /// `u8`, `u16` or `u32`: that many bits
    Int(u32),
}

/// whether an expression is a pointer, and to which type if that is known
#[derive(Clone, Debug)]
enum PtrKind {
    Int,
    Ptr(Option<String>),
}

/// the computed layout of a `struct`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructInfo {
    /// bytes, a multiple of `align`
    pub size: u32,
    pub align: u32,
    /// in declaration order
    pub fields: Vec<MemberInfo>,
}

/// one field of a struct
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberInfo {
    pub name: String,
    /// bytes from the start of the struct
    pub offset: u32,
    /// bytes, all of an array if it is one
    pub size: u32,
    /// bytes, of an element if it is an array
    pub align: u32,
    /// the field's type, an element type if it is an array
    pub ty: String,
    pub len: Option<u32>,
    /// the `T` of a `ptr T` field (or of an array of them), if it is one
    pub pointee: Option<String>,
}

/// where to point when a whole union is wrong
fn name_span(u: &DeclUnion) -> Span {
    u.subtype.name.span.clone()
}

/// where the words of a runtime struct literal go
enum Dest<'a> {
    /// a static and a byte offset into it
    Static(String, i128),
    /// bytes from `$sp`
    Stack(u32),
    /// the address a pointer expression holds
    Ptr(&'a Expr),
    /// bytes from the address the local in a frame slot holds
    Local(u32, u32),
    /// a static, a byte offset into it and runtime indices
    Dyn(String, i128, Idx<'a>),
}

/// the runtime indices of a place: each index expression with the type of
/// the element it steps over (its size scales the index)
type Idx<'a> = Vec<(&'a Expr, String)>;

/// a word of a static: where it is, how wide, and the bit-field of it if any
struct Loc<'a> {
    name: String,
    offset: i128,
    bits: u32,
    field: Option<FieldInfo>,
    /// runtime indices, added to `name + offset` (empty: a link-time address)
    idx: Idx<'a>,
}

impl Loc<'_> {
    /// the text of the address, `NAME` or `NAME + offset`
    fn addr(&self) -> String {
        if self.offset == 0 {
            self.name.clone()
        } else {
            format!("{} + {}", self.name, self.offset)
        }
    }
}

/// where a store's word lives
enum Where {
    /// a `let` local's own stack slot
    Slot(u32),
    /// a byte offset from the pointer a `let` local holds
    Ptr(u32, u32),
    /// a static, as the text of the address (`NAME + offset`)
    Static(String),
}

/// the instruction that loads (zero-extending) a word of `bits` bits
fn load_inst(bits: u32) -> &'static str {
    match bits {
        8 => "load8",
        16 => "load16",
        _ => "load32",
    }
}

/// the instruction that stores the low `bits` bits of a register
fn store_inst(bits: u32) -> &'static str {
    match bits {
        8 => "store8",
        16 => "store16",
        _ => "store32",
    }
}

/// the error was already reported
struct Abort;
type Res<T> = Result<T, Abort>;

type Scope = HashMap<String, Value>;

/// what `X.$size` (or `X.$len`) measures
#[derive(Clone, Copy)]
enum SizeOf<'a> {
    Static(&'a TypeRef),
    /// the element count of an array static, `X.$len`
    Len(&'a TypeRef),
    Bytes(u32),
}

const MAX_DEPTH: usize = 64;
/// what can happen at the end of a statement, for the missing-return check
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flow {
    /// control can clearly reach the end
    Falls,
    /// it never does: `return`, `break`, `loop` without `break`, a halt
    Stops,
    /// not known (a `const for`, a `const if` that cannot be decided here)
    Unknown,
}

impl Flow {
    /// one path of several: the end is reachable if any path reaches it
    fn any(self, other: Flow) -> Flow {
        match (self, other) {
            (Flow::Falls, _) | (_, Flow::Falls) => Flow::Falls,
            (Flow::Stops, Flow::Stops) => Flow::Stops,
            _ => Flow::Unknown,
        }
    }
}

/// the null pointer literal
pub const NULL: &str = "null";
/// default most `const for` iterations unrolled in one fn, all loops together;
/// the environment variable `OAKC_MAX_UNROLL` overrides it
pub const MAX_UNROLL_TOTAL: u64 = 65536;

/// a compile-time int is an unsigned 32-bit word, like a run-time one
fn wrap32(i: i128) -> i128 {
    i & 0xFFFF_FFFF
}
/// most iterations a `const for` is unrolled into
const MAX_UNROLL: i128 = 4096;
/// most bytes of a struct that is copied into a local, an argument or a result
const MAX_AGG: u32 = 1024;

/// words the parser reads as a statement keyword when they start a statement
const STMT_KEYWORDS: [&str; 10] =
    ["if", "else", "while", "loop", "for", "match", "let", "break", "continue", "return"];
/// the slot of a plain fn that returns a struct holds the address of the
/// caller's space for the result; no source name can spell this one
const RET_SLOT: &str = "$ret";

/// the function execution begins in
pub const ENTRY: &str = "_entry";

struct Compiler<'a> {
    file: &'a File,
    decls: HashMap<&'a str, &'a Decl>,
    consts: HashMap<String, Option<Value>>,
    resolving: HashSet<String>,
    unions: HashMap<String, Option<UnionInfo>>,
    structs: HashMap<String, Option<StructInfo>>,
    /// the statics laid out so far, see [`Analysis::statics`]
    placed: HashMap<String, StaticInfo>,
    /// asm calls being expanded, outermost first
    stack: Vec<(String, Span)>,
    /// compile-time names bound by `for` in the fn body being compiled
    locals: Scope,
    /// stack slots of the `let`s in scope, by name: the slot's index in the frame
    slots: HashMap<String, u32>,
    /// the pointee type of the `let`s in scope that hold a pointer to a known type
    ptrs: HashMap<String, String>,
    /// the signature of the `let`s and parameters in scope that hold a fn pointer
    fnsigs: HashMap<String, FnSig>,
    /// the type of the `let`s in scope that hold a word of a known (union) type
    vals: HashMap<String, String>,
    /// the locals (and by-value parameters) that own a struct: their slot holds
    /// the address of the struct's words in the frame, `ptrs` has its type
    aggs: HashSet<String>,
    /// slots the fn being compiled has allocated so far
    frame: u32,
    /// words pushed on the stack for a call being built (arguments); slots are
    /// `$sp`-relative, so they move up by this much meanwhile
    pushed: u32,
    /// whether the fn being compiled is plain, i.e. not `nude` or `thin`; only
    /// a plain fn has a frame, so only it may `let`
    plain: bool,
    /// the fn being compiled, for `return`
    cur_fn: Option<&'a DeclFn>,
    /// label of the fn's shared epilogue, set once a `return` jumps to it
    ret_label: Option<String>,
    /// end labels of the `loop`s being compiled, innermost last
    loops: Vec<String>,
    /// where `continue` jumps, innermost last (a `const for` copy has one too)
    conts: Vec<String>,
    /// counter for generated labels
    labels: u32,
    /// emit a `__lnN:` marker label before each statement (for the source map)
    map: bool,
    marks: Vec<Mark>,
    cur_fn_name: String,
    diags: Vec<Diagnostic>,
    /// where warnings were already given, `(file, line, column)`
    warned: HashSet<(String, usize, usize)>,
    /// `const for` iterations unrolled so far in this fn, and the most allowed
    unrolled: u64,
    max_unroll: u64,
}

impl<'a> Compiler<'a> {
    fn new(file: &'a File) -> Self {
        Self {
            file,
            decls: HashMap::new(),
            consts: HashMap::new(),
            resolving: HashSet::new(),
            unions: HashMap::new(),
            structs: HashMap::new(),
            placed: HashMap::new(),
            stack: Vec::new(),
            locals: Scope::new(),
            slots: HashMap::new(),
            ptrs: HashMap::new(),
            fnsigs: HashMap::new(),
            vals: HashMap::new(),
            aggs: HashSet::new(),
            frame: 0,
            pushed: 0,
            plain: false,
            cur_fn: None,
            ret_label: None,
            loops: Vec::new(),
            conts: Vec::new(),
            labels: 0,
            map: false,
            marks: Vec::new(),
            cur_fn_name: String::new(),
            diags: Vec::new(),
            warned: HashSet::new(),
            unrolled: 0,
            max_unroll: std::env::var("OAKC_MAX_UNROLL")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(MAX_UNROLL_TOTAL),
        }
    }

    fn run(&mut self) -> String {
        for d in &self.file.decls {
            if self.decls.insert(&d.name.name, d).is_some() {
                self.report(
                    &d.name.span,
                    format!("`{}` is already declared", d.name.name),
                );
            }
        }

        // an errored declaration was already reported: references to it fail
        // silently instead of cascading
        for d in &self.file.decls {
            if d.errored {
                match d.kind {
                    DeclKind::Const(_) => drop(self.consts.insert(d.name.name.clone(), None)),
                    DeclKind::Union(_) => drop(self.unions.insert(d.name.name.clone(), None)),
                    DeclKind::Struct(_) => drop(self.structs.insert(d.name.name.clone(), None)),
                    _ => {}
                }
            }
        }

        // lay out every union so mistakes are reported even if unused
        for d in &self.file.decls {
            if matches!(d.kind, DeclKind::Union(_)) {
                let _ = self.union_info(&d.name.name, &d.name.span);
            }
        }

        // lay out every struct likewise
        for d in &self.file.decls {
            if matches!(d.kind, DeclKind::Struct(_)) {
                let _ = self.struct_info(&d.name.name, &d.name.span);
            }
        }

        // check every fn signature: known types, no duplicate parameters; a
        // nude or thin fn has no frame, so it takes and returns nothing
        for d in &self.file.decls {
            let DeclKind::Fn(f) = &d.kind else { continue };
            let kind = if f.nude.is_some() { Some("nude") } else if f.thin.is_some() { Some("thin") } else { None };
            if let Some(kind) = kind {
                if let Some(p) = f.params.first() {
                    self.report(&p.name.span, format!("a `{kind}` fn has no frame, it cannot take parameters"));
                }
                if let Some(ty) = &f.ret {
                    self.report(&ty.span, format!("a `{kind}` fn has no frame, it cannot return a value"));
                }
                if kind == "thin" && d.name.name == ENTRY {
                    self.report(&d.name.span, "`_entry` cannot be `thin`: it has no caller to return to; make it plain or `nude`");
                }
                continue;
            }
            let mut seen: HashSet<&str> = HashSet::new();
            for p in &f.params {
                if !seen.insert(&p.name.name) {
                    self.report(&p.name.span, format!("duplicate parameter `{}`", p.name.name));
                }
                if let Some(ty) = &p.ty {
                    let _ = self.value_type_ok(ty);
                }
            }
            if let Some(ty) = &f.ret {
                let _ = self.value_type_ok(ty);
            }
        }

        // evaluate every const so mistakes are reported even if unused
        for d in &self.file.decls {
            if matches!(d.kind, DeclKind::Const(_)) {
                let _ = self.const_value(&d.name.name, &d.name.span);
            }
        }

        // execution starts at address 0, so `_entry` goes first
        let mut fns: Vec<&Decl> = self
            .file
            .decls
            .iter()
            .filter(|d| matches!(d.kind, DeclKind::Fn(_)))
            .collect();
        fns.sort_by_key(|d| d.name.name != ENTRY);

        let mut out = String::new();
        for d in fns {
            let DeclKind::Fn(f) = &d.kind else { continue };
            if d.errored {
                continue;
            }
            let mut lines = Vec::new();
            self.slots.clear();
            self.ptrs.clear();
            self.fnsigs.clear();
            self.vals.clear();
            self.aggs.clear();
            self.frame = 0;
            self.pushed = 0;
            self.unrolled = 0;
            self.plain = f.nude.is_none() && f.thin.is_none();
            // a plain fn's parameters are copied into its first slots on entry;
            // a fn that returns a struct is first given where to put it
            let mut hidden = 0;
            if self.plain {
                if f.ret.as_ref().and_then(|t| self.agg_decl_ty(t)).is_some() {
                    self.slots.insert(RET_SLOT.into(), self.frame);
                    self.frame += 1;
                    hidden = 1;
                }
                for p in &f.params {
                    self.slots.insert(p.name.name.clone(), self.frame);
                    if let Some(sig) = p.ty.as_ref().and_then(|t| t.sig.as_ref()) {
                        self.fnsigs.insert(p.name.name.clone(), (**sig).clone());
                    } else if let Some(t) = p.ty.as_ref().and_then(|t| t.pointee.as_ref()) {
                        self.ptrs.insert(p.name.name.clone(), t.name.name.clone());
                    } else if let Some(t) = p.ty.as_ref() {
                        if let Some(st) = self.agg_decl_ty(t) {
                            // by value: the caller passed the address of its copy
                            self.ptrs.insert(p.name.name.clone(), st);
                            self.aggs.insert(p.name.name.clone());
                        } else if matches!(
                            self.decls.get(t.name.name.as_str()).map(|d| &d.kind),
                            Some(DeclKind::Union(_))
                        ) && !t.is_array()
                        {
                            self.vals.insert(p.name.name.clone(), t.name.name.clone());
                        }
                    }
                    self.frame += 1;
                }
            }
            self.cur_fn = Some(f);
            self.cur_fn_name = d.name.name.clone();
            self.ret_label = None;
            if self.fn_block(&f.body, &mut lines).is_ok() {
                // can the end of the body be reached? (before the epilogue is laid out)
                let flow = self.flow_block(&f.body);
                if self.plain && f.ret.is_some() && flow == Flow::Falls {
                    self.report_note(
                        &d.name.span,
                        format!("not all paths of `{}` return a value", d.name.name),
                        "a fn with a return type must end every path in `return value`; the end of the body is reachable here",
                    );
                }
                // every `return` in a plain fn jumps here: frame teardown, `ret`
                let returned = self.ret_label.is_some();
                if let Some(l) = self.ret_label.take() {
                    lines.push(format!("{l}:"));
                }
                // the frame is only as big as the fn turned out to need; a
                // nude or thin fn never has one (see `alloc_frame`)
                debug_assert!(self.plain || self.frame == 0, "frame in a nude/thin fn");
                if self.plain && self.frame > 0 {
                    // the arguments sit above the return address, the last one
                    // lowest: copy each into its slot
                    let n = f.params.len() as u32 + hidden;
                    let mut pro = vec![format!("subimm32 $sp, {}", self.frame * 4)];
                    if self.plain {
                        for i in 0..n {
                            pro.push("mov32 $d1, $sp".into());
                            pro.push(format!("add $d1, {}", (self.frame + 1 + (n - 1 - i)) * 4));
                            pro.push("load32 $d2, $d1".into());
                            pro.push("mov32 $d1, $sp".into());
                            if i > 0 {
                                pro.push(format!("add $d1, {}", i * 4));
                            }
                            pro.push("store32 $d1, $d2".into());
                        }
                    }
                    lines.splice(0..0, pro);
                    lines.push(format!("add $sp, {}", self.frame * 4));
                }
                if f.thin.is_some() || (self.plain && (f.ret.is_some() || d.name.name != ENTRY)) {
                    lines.push("ret".into());
                } else if d.name.name == ENTRY && (flow != Flow::Stops || returned) {
                    // `_entry` has no caller to return to: falling off its end
                    // halts the machine (and spins, should the halt be ignored)
                    // instead of running into the next fn
                    self.labels += 1;
                    lines.push("movimm32 $d0, 1".into());
                    lines.push("ctlw $cflags".into());
                    lines.push(format!(".spin{}:", self.labels));
                    lines.push(format!("jump .spin{}", self.labels));
                }
                out.push_str(&d.name.name);
                out.push_str(":\n");
                for l in lines {
                    out.push_str("    ");
                    out.push_str(&l);
                    out.push('\n');
                }
            }
        }
        let statics = self.statics();
        out.push_str(&statics.to_asm());
        out
    }

    /// `.data` / `.bss` for the program's statics, in declaration order
    fn statics(&mut self) -> Statics {
        let (mut data, mut bss) = (String::new(), String::new());
        for d in &self.file.decls {
            let DeclKind::Static(s) = &d.kind else {
                continue;
            };
            if d.errored {
                continue;
            }
            let is_struct = matches!(
                self.decls.get(s.ty.name.name.as_str()).map(|d| &d.kind),
                Some(DeclKind::Struct(_))
            );
            let (bytes, elem_align) = match self
                .check_pointee(&s.ty)
                .and_then(|_| self.type_size_align(&s.ty.name))
            {
                Ok(v) => v,
                Err(Abort) => continue,
            };
            // `align(N)`: raises the alignment the static would get anyway
            let want = match &s.align {
                None => 1,
                Some(e) => match self.eval(e, &Scope::new()) {
                    Ok(Value::Int(n)) if n > 0 && n <= 4096 && (n & (n - 1)) == 0 => n as u64,
                    Ok(Value::Int(n)) => {
                        self.report(
                            e.span(),
                            format!("an alignment must be a power of two up to 4096, found {n}"),
                        );
                        continue;
                    }
                    Ok(v) => {
                        let found = format!("{}{}", v.type_name(), v.link_note());
                        self.report(
                            e.span(),
                            format!("an alignment must be an int, found {found}"),
                        );
                        continue;
                    }
                    Err(Abort) => continue,
                },
            };
            if is_struct && let Some(init) = &s.init {
                self.report(init.span(), "struct statics cannot have an initializer");
                continue;
            }
            if is_struct && s.ty.len.is_none() {
                let name = &d.name.name;
                let elem_align = (elem_align as u64).max(want);
                self.place(name, ".bss", elem_align, bytes, None);
                bss.push_str(&format!(
                    "    .align {elem_align}\n{name}:\n    .zero {bytes}\n"
                ));
                continue;
            }
            if let Some(len) = &s.ty.len {
                let n = match self.eval(len, &Scope::new()) {
                    Ok(Value::Int(n)) if (1..=u32::MAX as i128).contains(&n) => n as u64,
                    Ok(Value::Int(n)) => {
                        self.report(
                            len.span(),
                            format!("an array length must be positive, found {n}"),
                        );
                        continue;
                    }
                    Ok(v) => {
                        let found = format!("{}{}", v.type_name(), v.link_note());
                        self.report(
                            len.span(),
                            format!("an array length must be an int, found {found}"),
                        );
                        continue;
                    }
                    Err(Abort) => continue,
                };
                if let Some(init) = &s.init {
                    self.report(init.span(), "array statics cannot have an initializer");
                    continue;
                }
                let name = &d.name.name;
                let size = n * bytes as u64;
                // whole-page arrays (page tables) must start on a page boundary
                let align = if size.is_multiple_of(4096) {
                    4096
                } else {
                    elem_align as u64
                }
                .max(want);
                let bytes = size.min(u32::MAX as u64) as u32;
                self.place(name, ".bss", align, bytes, Some(n as u32));
                bss.push_str(&format!("    .align {align}\n{name}:\n    .zero {size}\n"));
                continue;
            }
            let dir = match bytes {
                1 => ".byte",
                2 => ".half",
                _ => ".word",
            };
            let name = &d.name.name;
            let al = (bytes as u64).max(want);
            let section = if s.init.is_some() { ".data" } else { ".bss" };
            self.place(name, section, al, bytes, None);
            match &s.init {
                None => bss.push_str(&format!("    .align {al}\n{name}:\n    .zero {bytes}\n")),
                Some(e) => {
                    let Ok(v) = self.eval(e, &Scope::new()) else {
                        continue;
                    };
                    let max = (1i128 << (bytes * 8)) - 1;
                    match v {
                        // `const { }` link-time values go to the assembler's `.word`
                        Value::Addr(..) | Value::Link(_) if matches!(e, Expr::ConstBlock { .. }) && bytes == 4 => {
                            data.push_str(&format!("    .align {al}\n{name}:\n    {dir} {v}\n"))
                        }
                        Value::Int(i) if (-(max / 2) - 1..=max).contains(&i) => {
                            data.push_str(&format!("    .align {al}\n{name}:\n    {dir} {i}\n"))
                        }
                        Value::Int(i) => self.diags.push(
                            Diagnostic::new()
                                .title(format!("{i} does not fit in {}", s.ty.name.name))
                                .highlight(e.span()),
                        ),
                        v => self.diags.push(
                            Diagnostic::new()
                                .title(format!(
                                    "a static's value must be an int, found {}",
                                    v.type_name()
                                ))
                                .highlight(e.span()),
                        ),
                    }
                }
            }
        }
        Statics { data, bss }
    }

    /// record where the static `name` goes, for [`Analysis::statics`]
    fn place(
        &mut self,
        name: &str,
        section: &'static str,
        align: u64,
        size: u32,
        len: Option<u32>,
    ) {
        let info = StaticInfo {
            section,
            align: align as u32,
            size,
            len,
        };
        self.placed.insert(name.to_string(), info);
    }

    // ---- diagnostics ----

    fn report(&mut self, span: &Span, title: impl Into<String>) {
        let mut d = Diagnostic::new().title(title).highlight(span);
        if let Some((name, call)) = self.stack.first() {
            d = d
                .highlight(call)
                .note(format!("in the expansion of `{name}`"));
        }
        self.diags.push(d);
    }

    /// a warning: printed, but it does not fail the build
    fn warn(&mut self, span: &Span, title: impl Into<String>, note: impl Into<String>) {
        // an unrolled body would repeat the same warning
        if !self.warned.insert((span.source.id.clone(), span.start.line, span.start.column)) {
            return;
        }
        self.diags.push(
            Diagnostic::new()
                .title(title)
                .highlight(span)
                .note(note)
                .warning(),
        );
    }

    /// `const_int` without reporting anything
    fn quiet_const_int(&mut self, e: &Expr) -> Option<i128> {
        let before = self.diags.len();
        let v = self.const_int(e);
        self.diags.truncate(before);
        v
    }

    /// `P = 0x1000`, `P = COUNT` (a `u32` static): an int assigned to a
    /// pointer without a cast is allowed but suspicious. 0 and `null` are fine.
    fn check_ptr_assign(&mut self, target: &Expr, value: &Expr) {
        if self.pointee_of(target).is_none() || matches!(value, Expr::Cast { .. }) {
            return;
        }
        let int = match value {
            Expr::Name(n)
                if !self.locals.contains_key(&n.name) && !self.slots.contains_key(&n.name) =>
            {
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Static(s)) => {
                        s.ty.len.is_none()
                            && s.ty.pointee.is_none()
                            && matches!(s.ty.name.name.as_str(), "u8" | "u16" | "u32")
                    }
                    _ => self.quiet_const_int(value).is_some_and(|v| v != 0),
                }
            }
            _ => !self.is_runtime(value) && self.quiet_const_int(value).is_some_and(|v| v != 0),
        };
        if int {
            self.warn(
                value.span(),
                "an int is assigned to a pointer without a cast",
                "write `x as ptr T` (or `null` for 0) to say the int is an address",
            );
        }
    }

    fn report_note(&mut self, span: &Span, title: impl Into<String>, note: impl Into<String>) {
        self.report(span, title);
        if let Some(d) = self.diags.pop() {
            self.diags.push(d.note(note));
        }
    }

    fn fail<T>(&mut self, span: &Span, title: impl Into<String>) -> Res<T> {
        self.report(span, title);
        Err(Abort)
    }

    fn fail_note<T>(&mut self, span: &Span, title: impl Into<String>, note: impl Into<String>) -> Res<T> {
        self.report(span, title);
        if let Some(d) = self.diags.pop() {
            self.diags.push(d.note(note));
        }
        Err(Abort)
    }

    /// `name` was called but is no fn
    fn unknown_fn<T>(&mut self, name: &Ident) -> Res<T> {
        let n = name.name.as_str();
        if n == "deref" {
            return self.fail_note(
                &name.span,
                "`deref` is a prefix operator, not a fn, and it cannot be followed by `(`",
                "`deref (p)` is read as a call of a fn named `deref`; write `deref p`, with the operand a name or a field",
            );
        }
        if self.slots.contains_key(n) || self.locals.contains_key(n) {
            return self.fail_note(
                &name.span,
                format!("`{n}` is a local that does not hold a fn pointer, it cannot be called"),
                "only a fn, or a value of a `fn(..)` type (a parameter, a static, or a `let` initialised from one), can be called",
            );
        }
        if STMT_KEYWORDS.contains(&n) {
            return self.fail_note(
                &name.span,
                format!("`{n}` is a keyword, not a fn"),
                "a keyword followed by `(` is read as a call; for `if`/`while`/`match` check the condition's parentheses and the statement",
            );
        }
        self.fail(&name.span, format!("unknown function `{n}`"))
    }

    // ---- constants ----

    fn const_value(&mut self, name: &str, use_span: &Span) -> Res<Value> {
        if let Some(v) = self.consts.get(name) {
            return v.clone().ok_or(Abort);
        }
        let Some(decl) = self.decls.get(name).copied() else {
            return self.fail(use_span, format!("unknown name `{name}`"));
        };
        let DeclKind::Const(c) = &decl.kind else {
            let what = match decl.kind {
                DeclKind::Fn(_) => "an fn",
                DeclKind::Static(_) => "a static (use `@name` for its address)",
                DeclKind::Union(_) => "a union (use `Name.field.mask` and friends)",
                DeclKind::Struct(_) => "a struct (use `Name.size` and `Name.field.offset`)",
                _ => "an asm function",
            };
            return self.fail(use_span, format!("`{name}` is {what}, not a value"));
        };
        if !self.resolving.insert(name.to_string()) {
            return self.fail(use_span, format!("const `{name}` depends on itself"));
        }
        let mut r = self.eval(&c.value, &Scope::new());
        if let (Ok(v), Some(ty)) = (&r, &c.ty) {
            let v = v.clone();
            if !matches!(self.has_type(&v, ty), Ok(true)) {
                let found = v.type_name();
                self.report(
                    &c.value.span().clone(),
                    format!("const `{name}` is declared {}, found {found}", ty.name.name),
                );
                r = Err(Abort);
            }
        }
        self.resolving.remove(name);
        self.consts
            .insert(name.to_string(), r.as_ref().ok().cloned());
        r
    }

    /// Bits in a storage type: `u8`, `u16`, `u32` or a union over one.
    fn type_bits(&mut self, ty: &TypeRef) -> Res<u32> {
        if ty.is_array() {
            return self.fail(
                &ty.span,
                "an array is not a storage type, only statics can be arrays",
            );
        }
        self.check_pointee(ty)?;
        self.name_bits(&ty.name.name, &ty.name.span)
    }

    /// The target of a pointer `ptr T` must be a type: `opaque` (no known
    /// layout), a storage type, a union, a struct or another pointer.
    fn check_pointee(&mut self, ty: &TypeRef) -> Res<()> {
        if let Some(sig) = &ty.sig {
            for t in sig.params.iter().chain(sig.ret.iter()) {
                if t.is_array() || self.is_struct(&t.name.name) && t.pointee.is_none() {
                    return self.fail(
                        &t.span,
                        "a fn pointer type cannot take or return an array or a struct by value; use a pointer",
                    );
                }
                self.check_pointee(t)?;
                if t.pointee.is_none() && t.sig.is_none() {
                    self.name_bits(&t.name.name, &t.name.span)?;
                }
            }
        }
        let Some(p) = &ty.pointee else {
            return Ok(());
        };
        // `ptr [N T]` is a pointer to the first `T` of an array: it is handled
        // as a `ptr T`
        if let Some(len) = &p.len {
            self.array_len(len)?;
        }
        self.check_pointee(p)?;
        let n = p.name.name.as_str();
        let known = n == "opaque"
            || STORAGE_TYPES.contains(&n)
            || matches!(
                self.decls.get(n).map(|d| &d.kind),
                Some(DeclKind::Union(_) | DeclKind::Struct(_))
            );
        if known {
            Ok(())
        } else {
            self.fail(
                &p.name.span,
                format!("`{n}` cannot be pointed to, expected opaque, u8, u16, u32, a union, a struct or a pointer"),
            )
        }
    }

    fn name_bits(&mut self, name: &str, span: &Span) -> Res<u32> {
        match name {
            "u8" => Ok(8),
            "u16" => Ok(16),
            "u32" | "ptr" | "fn" => Ok(32),
            other
                if matches!(
                    self.decls.get(other).map(|d| &d.kind),
                    Some(DeclKind::Union(_))
                ) =>
            {
                Ok(self.union_info(other, span)?.bits)
            }
            other => self.fail(
                span,
                format!("`{other}` is not a storage type, expected u8, u16, u32 or a union"),
            ),
        }
    }

    /// The (cached) layout of the union `name`. Fields are placed from the
    /// most significant bit down, and `_` takes whatever bits are left.
    fn union_info(&mut self, name: &str, use_span: &Span) -> Res<UnionInfo> {
        if let Some(i) = self.unions.get(name) {
            return i.clone().ok_or(Abort);
        }
        let Some(DeclKind::Union(u)) = self.decls.get(name).map(|d| &d.kind) else {
            return self.fail(use_span, format!("`{name}` is not a union"));
        };
        let u: &'a DeclUnion = u;
        if !self.resolving.insert(format!("union {name}")) {
            return self.fail(use_span, format!("union `{name}` contains itself"));
        }
        let r = self.layout_union(name, u);
        self.resolving.remove(&format!("union {name}"));
        self.unions
            .insert(name.to_string(), r.as_ref().ok().cloned());
        r
    }

    fn layout_union(&mut self, name: &str, u: &'a DeclUnion) -> Res<UnionInfo> {
        let bits = self.type_bits(&u.subtype)?;
        let mut widths: Vec<Option<u32>> = Vec::new(); // None = fill
        let mut ok = true;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut fill_at: Option<usize> = None;
        for (n, f) in u.fields.iter().flatten().enumerate() {
            if !seen.insert(&f.name.name) {
                self.report(&f.name.span, format!("duplicate field `{}`", f.name.name));
                ok = false;
            }
            match &f.width {
                FieldWidth::Fill(span) => {
                    if fill_at.replace(n).is_some() {
                        self.report(span, "only one field can be `_`");
                        ok = false;
                    }
                    widths.push(None);
                }
                FieldWidth::Bits(e) => match self.eval(e, &Scope::new()) {
                    Ok(Value::Int(w)) if (1..=bits as i128).contains(&w) => {
                        widths.push(Some(w as u32));
                    }
                    Ok(Value::Int(w)) => {
                        self.report(
                            &e.span().clone(),
                            format!("a field of `{name}` must be 1 to {bits} bits wide, not {w}"),
                        );
                        ok = false;
                        widths.push(Some(0));
                    }
                    Ok(v) => {
                        let found = v.type_name();
                        self.report(
                            &e.span().clone(),
                            format!("a field's width must be an int, found {found}"),
                        );
                        ok = false;
                        widths.push(Some(0));
                    }
                    Err(Abort) => {
                        ok = false;
                        widths.push(Some(0));
                    }
                },
            }
        }
        if !ok {
            return Err(Abort);
        }

        let used: u32 = widths.iter().flatten().sum();
        if used > bits {
            return self.fail(
                &name_span(u),
                format!(
                    "the fields of `{name}` need {used} bits but {} has only {bits}",
                    u.subtype.name.name
                ),
            );
        }
        let rest = bits - used;
        match fill_at {
            Some(_) if rest == 0 => {
                return self.fail(
                    &name_span(u),
                    format!("no bits are left for the `_` field of `{name}`"),
                );
            }
            None if !widths.is_empty() && rest != 0 => {
                return self.fail(
                    &name_span(u),
                    format!("the fields of `{name}` use {used} of {bits} bits, add a `_` field for the other {rest}"),
                );
            }
            _ => {}
        }

        let mut fields = Vec::new();
        let mut top = bits;
        for (f, w) in u.fields.iter().flatten().zip(&widths) {
            let width = w.unwrap_or(rest);
            top -= width;
            fields.push(FieldInfo {
                name: f.name.name.clone(),
                shift: top,
                width,
            });
        }
        Ok(UnionInfo { bits, fields })
    }

    /// The (cached) layout of the struct `name`: fields in order, each at a
    /// multiple of its alignment, the whole padded to the largest alignment.
    fn struct_info(&mut self, name: &str, use_span: &Span) -> Res<StructInfo> {
        if let Some(i) = self.structs.get(name) {
            return i.clone().ok_or(Abort);
        }
        let Some(DeclKind::Struct(st)) = self.decls.get(name).map(|d| &d.kind) else {
            return self.fail(use_span, format!("`{name}` is not a struct"));
        };
        let st: &'a DeclStruct = st;
        if !self.resolving.insert(format!("struct {name}")) {
            return self.fail(use_span, format!("struct `{name}` contains itself"));
        }
        let r = self.layout_struct(name, st);
        self.resolving.remove(&format!("struct {name}"));
        self.structs
            .insert(name.to_string(), r.as_ref().ok().cloned());
        r
    }

    fn layout_struct(&mut self, name: &str, st: &'a DeclStruct) -> Res<StructInfo> {
        let mut ok = true;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut fields = Vec::new();
        let (mut offset, mut align) = (0u32, 1u32);
        for f in &st.fields {
            if !seen.insert(&f.name.name) {
                self.report(
                    &f.name.span,
                    format!("field `{}` is declared twice", f.name.name),
                );
                ok = false;
                continue;
            }
            let Ok((elem, a)) = self
                .check_pointee(&f.ty)
                .and_then(|_| self.type_size_align(&f.ty.name))
            else {
                ok = false;
                continue;
            };
            let len = match &f.ty.len {
                Some(e) => match self.array_len(e) {
                    Ok(n) => Some(n),
                    Err(Abort) => {
                        ok = false;
                        continue;
                    }
                },
                None => None,
            };
            let size = elem.saturating_mul(len.unwrap_or(1));
            offset = offset.next_multiple_of(a);
            fields.push(MemberInfo {
                name: f.name.name.clone(),
                offset,
                size,
                align: a,
                ty: f.ty.name.name.clone(),
                len,
                pointee: f.ty.pointee.as_ref().map(|p| p.name.name.clone()),
            });
            offset = offset.saturating_add(size);
            align = align.max(a);
        }
        if st.fields.is_empty() {
            let span = self.decls[name].name.span.clone();
            self.report(&span, format!("struct `{name}` has no fields"));
            ok = false;
        }
        let mut size = offset.next_multiple_of(align);
        if let Some(e) = &st.bits {
            match self.array_len(e) {
                Ok(bits) if bits % 8 != 0 || (bits / 8) % align != 0 => {
                    self.report(
                        e.span(),
                        format!(
                            "struct `{name}` size of {bits} bits must be a multiple of 8 and of its alignment ({} bits)",
                            align * 8
                        ),
                    );
                    ok = false;
                }
                Ok(bits) if bits / 8 < offset => {
                    self.report(
                        e.span(),
                        format!(
                            "struct `{name}` is {bits} bits but its fields need {} bits",
                            offset * 8
                        ),
                    );
                    ok = false;
                }
                Ok(bits) => size = bits / 8,
                Err(Abort) => ok = false,
            }
        }
        if !ok {
            return Err(Abort);
        }
        Ok(StructInfo {
            size,
            align,
            fields,
        })
    }

    /// Bytes and alignment of a value of type `t`: a storage type or a struct.
    fn type_size_align(&mut self, t: &Ident) -> Res<(u32, u32)> {
        if matches!(
            self.decls.get(t.name.as_str()).map(|d| &d.kind),
            Some(DeclKind::Struct(_))
        ) {
            let i = self.struct_info(&t.name, &t.span)?;
            return Ok((i.size, i.align));
        }
        let bytes = self.name_bits(&t.name, &t.span)? / 8;
        Ok((bytes, bytes))
    }

    /// the length of an array, `[len T]`
    fn array_len(&mut self, len: &Expr) -> Res<u32> {
        match self.eval(len, &Scope::new())? {
            Value::Int(n) if (1..=u32::MAX as i128).contains(&n) => Ok(n as u32),
            Value::Int(n) => self.fail(
                len.span(),
                format!("an array length must be positive, found {n}"),
            ),
            v => self.fail(
                len.span(),
                format!("an array length must be an int, found {}{}", v.type_name(), v.link_note()),
            ),
        }
    }

    fn has_type(&mut self, v: &Value, ty: &TypeRef) -> Res<bool> {
        if ty.is_array() {
            return self.fail(
                &ty.span,
                "arrays only exist in memory, only statics can be arrays",
            );
        }
        let n = ty.name.name.as_str();
        // a union is an int with a name
        if matches!(self.decls.get(n).map(|d| &d.kind), Some(DeclKind::Union(_))) {
            self.union_info(n, &ty.name.span)?;
            return Ok(matches!(v, Value::Int(_)));
        }
        if !VALUE_TYPES.contains(&n) {
            return self.fail(
                &ty.name.span,
                format!(
                    "unknown type `{n}`, expected one of: {}",
                    VALUE_TYPES.join(", ")
                ),
            );
        }
        Ok(n == "any" || n == v.type_name())
    }

    // ---- expressions ----

    /// `X.$size` of a static (its total bytes), `X.$len` of an array static or
    /// `X.$size` of a builtin storage type
    /// (`u8`, `u16`, `u32`, `ptr`), when `e` is one
    fn size_target(&self, e: &Expr) -> Option<SizeOf<'a>> {
        let Expr::Field { base, name, .. } = e else {
            return None;
        };
        let Expr::Name(id) = &**base else { return None };
        if !(name.name == "$size" || name.name == "$len")
            || self.locals.contains_key(&id.name)
            || self.slots.contains_key(&id.name)
        {
            return None;
        }
        match self.decls.get(id.name.as_str()).map(|d| &d.kind) {
            Some(DeclKind::Static(s)) if name.name == "$len" => {
                s.ty.len.is_some().then_some(SizeOf::Len(&s.ty))
            }
            Some(DeclKind::Static(s)) => Some(SizeOf::Static(&s.ty)),
            None if name.name == "$len" => None,
            None => match id.name.as_str() {
                "u8" => Some(SizeOf::Bytes(1)),
                "u16" => Some(SizeOf::Bytes(2)),
                "u32" | "ptr" => Some(SizeOf::Bytes(4)),
                _ => None,
            },
            _ => None,
        }
    }

    fn size_value(&mut self, t: SizeOf<'a>) -> Res<Value> {
        match t {
            SizeOf::Bytes(n) => Ok(Value::Int(n as i128)),
            SizeOf::Len(ty) => {
                let l = ty.len.as_ref().unwrap();
                Ok(Value::Int(self.array_len(l)? as i128))
            }
            SizeOf::Static(ty) => {
                self.check_pointee(ty)?;
                let (bytes, _) = self.type_size_align(&ty.name)?;
                let n = match &ty.len {
                    Some(l) => self.array_len(l)? as i128,
                    None => 1,
                };
                Ok(Value::Int(bytes as i128 * n))
            }
        }
    }

    fn eval(&mut self, e: &Expr, scope: &Scope) -> Res<Value> {
        if let Some(t) = self.size_target(e)
            && let Expr::Field { base: b, .. } = e
            && let Expr::Name(id) = &**b
            && !scope.contains_key(&id.name)
        {
            return self.size_value(t);
        }
        match e {
            Expr::Int { value, span } => {
                if *value > u32::MAX as u64 {
                    return self.fail_note(
                        span,
                        format!("integer {value} does not fit in 32 bits"),
                        "compile-time integers are unsigned 32-bit words, like run-time ones",
                    );
                }
                Ok(Value::Int(*value as i128))
            }
            Expr::Str { value, .. } => Ok(Value::Str(value.clone())),
            Expr::Name(id) => match scope.get(&id.name) {
                Some(v) => Ok(v.clone()),
                None if matches!(
                    self.decls.get(id.name.as_str()).map(|d| &d.kind),
                    Some(DeclKind::Union(_))
                ) =>
                {
                    self.union_info(&id.name, &id.span)?;
                    Ok(Value::Union(id.name.clone()))
                }
                None if matches!(
                    self.decls.get(id.name.as_str()).map(|d| &d.kind),
                    Some(DeclKind::Struct(_))
                ) =>
                {
                    self.struct_info(&id.name, &id.span)?;
                    Ok(Value::Struct(id.name.clone()))
                }
                None if self.is_null(&id.name) => Ok(Value::Int(0)),
                None => self.const_value(&id.name, &id.span),
            },
            Expr::Macro(m) => match section_label(&m.name.name) {
                Some(label) if !self.decls.contains_key(m.name.name.as_str()) => {
                    if !m.args.is_empty() {
                        return self.fail(&m.span, format!("`{}!` takes no arguments", m.name.name));
                    }
                    Ok(Value::Addr(label.into(), 0))
                }
                _ => self.fail(
                    &m.span,
                    format!("`{}!` cannot be used as a value", m.name.name),
                ),
            },
            Expr::AddrOf { name, span } => {
                match self.decls.get(name.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Static(_) | DeclKind::Fn(_)) => {
                        Ok(Value::Addr(name.name.clone(), 0))
                    }
                    Some(_) => self.fail(
                        span,
                        format!(
                            "`{}` is not a static or an fn, it has no address",
                            name.name
                        ),
                    ),
                    None => self.fail(&name.span, format!("unknown name `{}`", name.name)),
                }
            }
            Expr::Ref { span, .. } => self.fail(
                span,
                "`&` can only be assigned to a pointer static, as in `P = &X`",
            ),
            Expr::Register { name, span } => {
                let lower = name.to_lowercase();
                if DataRegister::from_name(&lower).is_some() {
                    Ok(Value::Reg(lower))
                } else if ControlRegister::from_name(&lower).is_some() {
                    Ok(Value::Ctl(lower))
                } else {
                    self.fail(span, format!("unknown register `${name}`"))
                }
            }
            Expr::Unary {
                op: UnOp::Deref,
                span,
                ..
            } => self.fail(span, "`deref` loads at runtime, it is not a compile-time value"),
            Expr::Unary { op, operand, span } => {
                let v = self.eval(operand, scope)?;
                let Value::Int(i) = v else {
                    return self.fail(
                        span,
                        format!("cannot apply a unary operator to {}", v.type_name()),
                    );
                };
                Ok(Value::Int(match op {
                    // 32-bit words: `-1` is `0xFFFFFFFF`
                    UnOp::Neg => wrap32(-i),
                    UnOp::Not => (i == 0) as i128,
                    UnOp::BitNot => wrap32(!i),
                    UnOp::Deref => unreachable!(),
                }))
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let l = self.eval(lhs, scope)?;
                // short-circuit
                match op {
                    BinOp::And if !self.truthy(&l, lhs.span())? => return Ok(Value::Int(0)),
                    BinOp::Or if self.truthy(&l, lhs.span())? => return Ok(Value::Int(1)),
                    _ => {}
                }
                let r = self.eval(rhs, scope)?;
                self.binary(*op, l, r, span)
            }
            Expr::Field { base, name, span } => {
                let prop = name.name.strip_prefix('$');
                let mut root = &**base;
                while let Expr::Field { base, .. } = root {
                    root = base;
                }
                if prop.is_some()
                    && let Expr::Name(id) = root
                    && !scope.contains_key(&id.name)
                    && (self.locals.contains_key(&id.name) || self.slots.contains_key(&id.name))
                {
                    return self.fail(
                        span,
                        format!(
                            "`.{}` is a compile-time property of types and statics, `{}` is a runtime value",
                            name.name, id.name
                        ),
                    );
                }
                match (self.eval(base, scope)?, prop) {
                (Value::Str(s), Some("len")) => Ok(Value::Int(s.len() as i128)),
                (Value::Str(_), Some(p)) => {
                    self.fail(span, no_such(&format!("${p}"), "a str", &["$len"]))
                }
                (Value::Union(u), Some(p)) => {
                    let info = self.union_info(&u, span)?;
                    match p {
                        "size" => Ok(Value::Int(info.size() as i128)),
                        "bits" => Ok(Value::Int(info.bits as i128)),
                        p => self.fail(
                            span,
                            no_such(&format!("${p}"), &format!("union `{u}`"), &["$size", "$bits"]),
                        ),
                    }
                }
                (Value::Union(u), None) => {
                    let info = self.union_info(&u, span)?;
                    let f = name.name.as_str();
                    if info.fields.iter().any(|x| x.name == f) {
                        Ok(Value::Field(u, f.to_string()))
                    } else {
                        let mut ok: Vec<String> = vec!["$size".into(), "$bits".into()];
                        ok.extend(info.fields.iter().map(|x| x.name.clone()));
                        let ok: Vec<&str> = ok.iter().map(|x| x.as_str()).collect();
                        self.fail(span, no_such(f, &format!("union `{u}`"), &ok))
                    }
                }
                (Value::Field(u, field), Some(p)) => {
                    let info = self.union_info(&u, span)?;
                    let f = info.fields.iter().find(|x| x.name == field).unwrap();
                    let max = (1i128 << f.width) - 1;
                    match p {
                        "shift" => Ok(Value::Int(f.shift as i128)),
                        "width" => Ok(Value::Int(f.width as i128)),
                        "max" => Ok(Value::Int(max)),
                        "mask" => Ok(Value::Int(max << f.shift)),
                        p => self.fail(
                            span,
                            no_such(
                                &format!("${p}"),
                                &format!("`{u}.{field}`"),
                                &["$shift", "$width", "$mask", "$max"],
                            ),
                        ),
                    }
                }
                (Value::Field(u, field), None) => self.fail(
                    span,
                    no_such(
                        &name.name,
                        &format!("`{u}.{field}`"),
                        &["$shift", "$width", "$mask", "$max"],
                    ),
                ),
                (Value::Struct(st), Some(p)) => {
                    let info = self.struct_info(&st, span)?;
                    match p {
                        "size" => Ok(Value::Int(info.size as i128)),
                        "align" => Ok(Value::Int(info.align as i128)),
                        p => self.fail(
                            span,
                            no_such(&format!("${p}"), &format!("struct `{st}`"), &["$size", "$align"]),
                        ),
                    }
                }
                (Value::Struct(st), None) => {
                    let info = self.struct_info(&st, span)?;
                    let f = name.name.as_str();
                    match info.fields.iter().find(|x| x.name == f) {
                        Some(m) => Ok(Value::Member(Member {
                            path: format!("{st}.{f}"),
                            offset: m.offset,
                            size: m.size,
                            ty: m.ty.clone(),
                            len: m.len,
                        })),
                        None => {
                            let mut ok: Vec<String> = vec!["$size".into(), "$align".into()];
                            ok.extend(info.fields.iter().map(|x| x.name.clone()));
                            let ok: Vec<&str> = ok.iter().map(|x| x.as_str()).collect();
                            self.fail(span, no_such(f, &format!("struct `{st}`"), &ok))
                        }
                    }
                }
                (Value::Member(m), Some(p)) => match p {
                    "offset" => Ok(Value::Int(m.offset as i128)),
                    "size" => Ok(Value::Int(m.size as i128)),
                    "len" if m.len.is_some() => Ok(Value::Int(m.len.unwrap() as i128)),
                    p => {
                        let mut ok = vec!["$offset", "$size"];
                        if m.len.is_some() {
                            ok.push("$len");
                        }
                        self.fail(span, no_such(&format!("${p}"), &format!("`{}`", m.path), &ok))
                    }
                },
                (Value::Member(m), None) => {
                    let f = name.name.as_str();
                    // `Struct.a.b`, when `a` is itself a struct
                    let inner_fields = match (&m.len, self.decls.get(m.ty.as_str())) {
                        (None, Some(d)) if matches!(d.kind, DeclKind::Struct(_)) => {
                            self.struct_info(&m.ty, span)?.fields
                        }
                        _ => vec![],
                    };
                    match inner_fields.iter().find(|x| x.name == f) {
                        Some(i) => Ok(Value::Member(m.child(i))),
                        None => {
                            let mut ok: Vec<String> = vec!["$offset".into(), "$size".into()];
                            if m.len.is_some() {
                                ok.push("$len".into());
                            }
                            ok.extend(inner_fields.iter().map(|x| x.name.clone()));
                            let ok: Vec<&str> = ok.iter().map(|x| x.as_str()).collect();
                            self.fail(span, no_such(f, &format!("`{}`", m.path), &ok))
                        }
                    }
                }
                (v, _) => self.fail(span, format!("{} has no field `{}`", v.type_name(), name.name)),
                }
            }
            Expr::Call { span, .. } => self.fail(
                span,
                "a call is only supported in a fn body, as a statement, a `let` value, an assignment value or an argument",
            ),
            Expr::Index { span, .. } => {
                self.fail(span, "indexing is only supported as an assignment target")
            }
            Expr::Mem { inner, span } => match self.eval(inner, scope)? {
                v @ Value::Reg(_) => Ok(Value::Mem(Box::new(v))),
                v => self.fail(
                    span,
                    format!("a memory operand needs a register, found {}", v.type_name()),
                ),
            },
            Expr::Literal { ty, fields, .. } => self.literal(ty, fields, scope),
            Expr::Asm { span, .. } => self.fail(
                span,
                "`asm { ... }` as a value is only supported as the value of a `match`",
            ),
            Expr::Cast { expr, ty, span } => {
                let to = self.cast_target(ty)?;
                self.check_cast_source(expr)?;
                let v = self.eval(expr, scope)?;
                self.cast_value(v, to, span)
            }
            Expr::TypeTest { expr, ty, .. } => {
                let v = self.eval(expr, scope)?;
                Ok(Value::Int(self.has_type(&v, ty)? as i128))
            }
            Expr::ConstBlock { expr, .. } => match self.const_eval(expr, scope)? {
                v @ (Value::Int(_) | Value::Addr(..) | Value::Link(_)) => Ok(v),
                _ => self.fail(
                    expr.span(),
                    "`const { }` can only contain compile-time or link-time values",
                ),
            },
        }
    }

    /// what `as ty` converts to: `ptr T` (a known `T`) or `u8`/`u16`/`u32`
    fn cast_target(&mut self, ty: &TypeRef) -> Res<CastTo> {
        if ty.is_array() {
            return self.fail(&ty.span, "cannot cast to an array type, cast to `ptr T` instead");
        }
        match ty.name.name.as_str() {
            "ptr" => {
                self.check_pointee(ty)?;
                Ok(CastTo::Ptr(()))
            }
            "u8" => Ok(CastTo::Int(8)),
            "u16" => Ok(CastTo::Int(16)),
            "u32" => Ok(CastTo::Int(32)),
            n if matches!(
                self.decls.get(n).map(|d| &d.kind),
                Some(DeclKind::Struct(_) | DeclKind::Union(_))
            ) =>
            {
                let n = n.to_string();
                self.fail(
                    &ty.span,
                    format!("cannot cast to `{n}`, only to `ptr T`, `u8`, `u16` or `u32`; to read a `{n}` at an address, cast to `ptr {n}`"),
                )
            }
            n => {
                let n = n.to_string();
                self.fail(
                    &ty.span,
                    format!("cannot cast to `{n}`, only to `ptr T`, `u8`, `u16` or `u32`"),
                )
            }
        }
    }

    /// the pointee of `ptr T` if `ty` is one, without checking it
    fn cast_pointee(ty: &TypeRef) -> Option<String> {
        if ty.name.name != "ptr" || ty.is_array() {
            return None;
        }
        ty.pointee.as_ref().map(|p| p.name.name.clone())
    }

    /// a struct or an array is not a word, so it cannot be cast
    fn check_cast_source(&mut self, e: &Expr) -> Res<()> {
        if let Some(t) = self.place_ty(e) {
            let desc = self.describe(e);
            if t.array {
                return self.fail(
                    e.span(),
                    format!("cannot cast `{desc}`, it is an array; use `&{desc}[0]` for a pointer to its first element"),
                );
            }
            if self.is_struct(&t.ty) {
                return self.fail(
                    e.span(),
                    format!("cannot cast `{desc}`, it is a struct `{}`; take its address with `&{desc}`", t.ty),
                );
            }
        }
        Ok(())
    }

    /// `v as to` for a compile-time value: a pointer is a word, so only the
    /// width of a `u8`/`u16` changes it
    fn cast_value(&mut self, v: Value, to: CastTo, span: &Span) -> Res<Value> {
        match (v, to) {
            (Value::Int(i), CastTo::Ptr(_)) => {
                if !(-(1i128 << 31)..=u32::MAX as i128).contains(&i) {
                    return self.fail(span, format!("value {i} does not fit in 32 bits"));
                }
                Ok(Value::Int(i & 0xFFFF_FFFF))
            }
            (Value::Int(i), CastTo::Int(bits)) => Ok(Value::Int(i & ((1i128 << bits) - 1))),
            (v @ (Value::Addr(..) | Value::Link(_) | Value::Reg(_)), CastTo::Ptr(_) | CastTo::Int(32)) => Ok(v),
            (v @ (Value::Addr(..) | Value::Link(_)), CastTo::Int(bits)) => self.fail(
                span,
                format!(
                    "cannot cut {} to {bits} bits at compile time: it is a link-time value",
                    v.type_name()
                ),
            ),
            (v, _) => self.fail(span, format!("cannot cast a {}, only an int or a pointer", v.type_name())),
        }
    }

    /// The body of a `const { }`: only compile-time and link-time operands.
    /// An int when everything folds, `Addr` for `addr +/- int`, otherwise a
    /// `Link` holding assembler expression text (arithmetic there is exact in
    /// `i128`; the assembler checks the final range and shift amounts).
    fn const_eval(&mut self, e: &Expr, scope: &Scope) -> Res<Value> {
        use BinOp::*;
        let bad = |c: &mut Self, sp: &Span| -> Res<Value> {
            c.fail(sp, "`const { }` can only contain compile-time or link-time values")
        };
        match e {
            Expr::Int { .. } | Expr::AddrOf { .. } | Expr::Macro(_) | Expr::ConstBlock { .. } => {
                self.eval(e, scope)
            }
            Expr::Name(n) => {
                let is_static = matches!(
                    self.decls.get(n.name.as_str()).map(|d| &d.kind),
                    Some(DeclKind::Static(_))
                );
                if !scope.contains_key(&n.name)
                    && (self.slots.contains_key(&n.name) || is_static)
                {
                    return bad(self, &n.span);
                }
                self.eval(e, scope)
            }
            Expr::Field { .. } if self.size_target(e).is_some() => self.eval(e, scope),
            Expr::Field { base, span, .. } => {
                // a property of a struct, union or const, never a place
                let mut root = &**base;
                while let Expr::Field { base, .. } = root {
                    root = base;
                }
                if !matches!(root, Expr::Name(_)) {
                    return bad(self, span);
                }
                let v = self.const_eval(root, scope)?;
                if !matches!(v, Value::Union(_) | Value::Struct(_)) {
                    return bad(self, span);
                }
                self.eval(e, scope)
            }
            Expr::Cast { expr, ty, span } => {
                let to = self.cast_target(ty)?;
                let v = self.const_eval(expr, scope)?;
                self.cast_value(v, to, span)
            }
            Expr::Unary { op: UnOp::Neg | UnOp::BitNot, operand, .. } => {
                let neg = matches!(e, Expr::Unary { op: UnOp::Neg, .. });
                match self.const_eval(operand, scope)? {
                    Value::Int(i) => Ok(Value::Int(if neg { -i } else { !i })),
                    v @ (Value::Addr(..) | Value::Link(_)) => {
                        Ok(Value::Link(format!("({}{v})", if neg { "-" } else { "~" })))
                    }
                    _ => bad(self, e.span()),
                }
            }
            Expr::Binary {
                op: op @ (Add | Sub | Mul | Div | Rem | Shl | Shr | BitAnd | BitOr | BitXor),
                lhs,
                rhs,
                span,
            } => {
                let l = self.const_eval(lhs, scope)?;
                let r = self.const_eval(rhs, scope)?;
                let sym = match op {
                    Add => "+",
                    Sub => "-",
                    Mul => "*",
                    Div => "/",
                    Rem => "%",
                    Shl => "<<",
                    Shr => ">>",
                    BitAnd => "&",
                    BitOr => "|",
                    _ => "^",
                };
                let link = |v: &Value| matches!(v, Value::Addr(..) | Value::Link(_));
                match (&l, &r) {
                    (Value::Int(_), Value::Int(_)) => self.binary(*op, l, r, span),
                    (Value::Addr(..), Value::Int(_)) if matches!(op, Add | Sub) => {
                        self.binary(*op, l, r, span)
                    }
                    (Value::Int(_), Value::Addr(..)) if *op == Add => self.binary(*op, l, r, span),
                    _ if link(&l) || link(&r) => {
                        let part = |v: &Value| match v {
                            Value::Addr(_, off) if *off != 0 => format!("({v})"),
                            Value::Int(i) if *i < 0 => format!("({i})"),
                            v => v.to_string(),
                        };
                        Ok(Value::Link(format!("({} {sym} {})", part(&l), part(&r))))
                    }
                    _ => bad(self, span),
                }
            }
            _ => bad(self, e.span()),
        }
    }

    /// `{: Union .field = value, ...}`: the fields are packed into one int,
    /// unnamed fields are zero. A field may hold an address, but only the
    /// topmost one, where the address lands in place unshifted (like a page
    /// table entry's frame); the result is then `label + flags`.
    fn literal(&mut self, ty: &Ident, fields: &[FieldInit], scope: &Scope) -> Res<Value> {
        if self.is_struct(&ty.name) {
            return self.fail(
                &ty.span,
                format!(
                    "a `{}` literal is written to memory, use it as a `let` initializer or store it to a static or `*ptr`",
                    ty.name
                ),
            );
        }
        if !matches!(
            self.decls.get(ty.name.as_str()).map(|d| &d.kind),
            Some(DeclKind::Union(_))
        ) {
            return self.fail(
                &ty.span,
                format!("`{}` is not a union, only unions have literals", ty.name),
            );
        }
        let info = self.union_info(&ty.name, &ty.span)?;
        let mut ok = true;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut bits: i128 = 0;
        let mut addr: Option<(String, i128)> = None;
        // link-time fields, each already shifted into place
        let mut links: Vec<String> = Vec::new();
        for f in fields {
            let Some(fi) = info.fields.iter().find(|x| x.name == f.name.name) else {
                self.report(
                    &f.name.span,
                    format!("union `{}` has no field `{}`", ty.name, f.name.name),
                );
                ok = false;
                continue;
            };
            if !seen.insert(&f.name.name) {
                self.report(
                    &f.name.span,
                    format!("field `{}` is set twice", f.name.name),
                );
                ok = false;
                continue;
            }
            if self.local_slot(&f.value).is_some() {
                self.report(
                    f.value.span(),
                    format!(
                        "`{}.{}` is a bit-field, a `{}` literal is packed by the compiler so its value must be known at compile time; store the field afterwards with `local.{} = value`",
                        ty.name, f.name.name, ty.name, f.name.name
                    ),
                );
                ok = false;
                continue;
            }
            let Ok(v) = self.eval(&f.value, scope) else {
                ok = false;
                continue;
            };
            let max = (1i128 << fi.width) - 1;
            match v {
                Value::Int(i) if (0..=max).contains(&i) => bits |= i << fi.shift,
                Value::Int(i) => {
                    self.report(
                        f.value.span(),
                        format!(
                            "{i} does not fit in `{}.{}`, which is {} bit(s) wide (max {max})",
                            ty.name, f.name.name, fi.width
                        ),
                    );
                    ok = false;
                }
                // a link-time field value: the assembler packs it. A field below
                // the top is masked to its width; the top one overflows into
                // the assembler's 32-bit range check instead
                Value::Link(t) => {
                    let t = if fi.shift + fi.width < info.bits {
                        format!("({t} & {max})")
                    } else {
                        t
                    };
                    links.push(if fi.shift > 0 { format!("({t} << {})", fi.shift) } else { t });
                }
                Value::Addr(label, off) if fi.shift + fi.width == info.bits && fi.shift > 0 => {
                    if addr.replace((label, off)).is_some() {
                        self.report(f.value.span(), "a literal can hold only one address");
                        ok = false;
                    }
                }
                Value::Addr(..) => {
                    self.report(
                        f.value.span(),
                        format!(
                            "an address can only go in the topmost field of `{}`, not `{}`",
                            ty.name, f.name.name
                        ),
                    );
                    ok = false;
                }
                v => {
                    self.report(
                        f.value.span(),
                        format!(
                            "field `{}` must be an int, found {}",
                            f.name.name,
                            v.type_name()
                        ),
                    );
                    ok = false;
                }
            }
        }
        if !ok {
            return Err(Abort);
        }
        if !links.is_empty() {
            let mut terms = Vec::new();
            let has_addr = addr.is_some();
            if let Some((label, off)) = addr {
                terms.push(format!("({})", Value::Addr(label, off + bits)));
            }
            terms.extend(links);
            if !has_addr && bits != 0 {
                terms.push(bits.to_string());
            }
            return Ok(Value::Link(format!("({})", terms.join(" | "))));
        }
        Ok(match addr {
            Some((label, off)) => Value::Addr(label, off + bits),
            None => Value::Int(bits),
        })
    }

    fn truthy(&mut self, v: &Value, span: &Span) -> Res<bool> {
        match v {
            Value::Int(i) => Ok(*i != 0),
            _ => self.fail(
                span,
                format!("expected an int condition, found {}", v.type_name()),
            ),
        }
    }

    fn binary(&mut self, op: BinOp, l: Value, r: Value, span: &Span) -> Res<Value> {
        use BinOp::*;
        let out = match (&l, &r) {
            (Value::Int(a), Value::Int(b)) => {
                // unsigned 32-bit words, as at run time: arithmetic wraps,
                // `<` and `>` are unsigned
                let (a, b) = (wrap32(*a), wrap32(*b));
                let checked = match op {
                    Add => Some(wrap32(a + b)),
                    Sub => Some(wrap32(a - b)),
                    Mul => Some(wrap32(a * b)),
                    Div | Rem if b == 0 => return self.fail(span, "division by zero"),
                    Div => a.checked_div(b),
                    Rem => a.checked_rem(b),
                    Shl | Shr if !(0..32).contains(&b) => {
                        return self.fail(span, "shift amount out of range, a word has 32 bits");
                    }
                    Shl => Some(wrap32(a << b)),
                    Shr => Some(a >> b),
                    BitAnd => Some(a & b),
                    BitOr => Some(a | b),
                    BitXor => Some(a ^ b),
                    Eq => Some((a == b) as i128),
                    Ne => Some((a != b) as i128),
                    Lt => Some((a < b) as i128),
                    Le => Some((a <= b) as i128),
                    Gt => Some((a > b) as i128),
                    Ge => Some((a >= b) as i128),
                    And => Some((a != 0 && b != 0) as i128),
                    Or => Some((a != 0 || b != 0) as i128),
                };
                match checked {
                    Some(v) => Value::Int(v),
                    None => return self.fail(span, "arithmetic overflow"),
                }
            }
            (Value::Str(a), Value::Str(b)) if op == Add => Value::Str(format!("{a}{b}")),
            (Value::Addr(a, off), Value::Int(b)) | (Value::Int(b), Value::Addr(a, off))
                if op == Add || (op == Sub && matches!(l, Value::Addr(..))) =>
            {
                // an offset is signed: `@x - 4` and `@x + 0xFFFFFFFC` agree
                let b = if *b >= 1 << 31 { *b - (1 << 32) } else { *b };
                let b = if op == Sub { -b } else { b };
                match off.checked_add(b) {
                    Some(o) => Value::Addr(a.clone(), o),
                    None => return self.fail(span, "arithmetic overflow"),
                }
            }
            (a, b) if op == Eq && a.type_name() == b.type_name() => Value::Int((a == b) as i128),
            (a, b) if op == Ne && a.type_name() == b.type_name() => Value::Int((a != b) as i128),
            _ if matches!(l, Value::Addr(..)) || matches!(r, Value::Addr(..)) => {
                return self.fail(
                    span,
                    format!(
                        "cannot apply {op:?} to {} and {}: an address is a link-time value, not a compile-time constant; it can only be computed at runtime, in a fn body",
                        l.type_name(),
                        r.type_name()
                    ),
                );
            }
            _ => {
                return self.fail(
                    span,
                    format!(
                        "cannot apply {op:?} to {} and {}",
                        l.type_name(),
                        r.type_name()
                    ),
                );
            }
        };
        Ok(out)
    }

    // ---- structs as values ----

    /// the struct a declared type names, when it is the struct itself (a
    /// parameter or result passed by value), not a pointer or an array
    fn agg_decl_ty(&self, t: &TypeRef) -> Option<String> {
        (t.pointee.is_none() && !t.is_array() && self.is_struct(&t.name.name))
            .then(|| t.name.name.clone())
    }

    /// a parameter or result type: a storage type, or a struct passed by value
    fn value_type_ok(&mut self, ty: &TypeRef) -> Res<()> {
        let Some(st) = self.agg_decl_ty(ty) else {
            return self.type_bits(ty).map(|_| ());
        };
        self.agg_size(&st, &ty.span).map(|_| ())
    }

    /// bytes of the struct `ty` to copy: a whole number of words, and not more
    /// than `MAX_AGG`
    fn agg_size(&mut self, ty: &str, span: &Span) -> Res<u32> {
        let size = self.struct_info(ty, span)?.size;
        if size % 4 != 0 {
            return self.fail(
                span,
                format!("struct `{ty}` is {size} byte(s), copying it needs a multiple of 4"),
            );
        }
        if size > MAX_AGG {
            return self.fail(
                span,
                format!(
                    "struct `{ty}` is {size} bytes, a local, argument or result holds at most {MAX_AGG}; use a pointer"
                ),
            );
        }
        Ok(size)
    }

    /// the struct a `local.a.b` place is of: the slot of the local (a pointer
    /// local, or one that owns a struct), the byte offset and the type
    fn local_path(&self, e: &Expr) -> Option<(u32, u32, String)> {
        let mut path = Vec::new();
        let mut root = e;
        while let Expr::Field { base, name, .. } = root {
            if name.name.starts_with('$') {
                return None;
            }
            path.push(&name.name);
            root = base;
        }
        let Expr::Name(n) = root else { return None };
        if path.is_empty() || self.locals.contains_key(&n.name) {
            return None;
        }
        let slot = *self.slots.get(&n.name)?;
        let mut ty = self.ptrs.get(&n.name)?.clone();
        let mut offset = 0;
        for f in path.iter().rev() {
            let Some(Some(info)) = self.structs.get(&ty) else {
                return None;
            };
            let m = info.fields.iter().find(|x| &x.name == *f)?;
            if m.len.is_some() {
                return None;
            }
            offset += m.offset;
            ty = m.ty.clone();
        }
        Some((slot, offset, ty))
    }

    /// the struct `e` is, when it is a whole struct: a static (or element or
    /// field of one), `deref p`, `p[i]`, a local that owns one or a field of
    /// it, a call of a fn that returns one, or a literal
    fn agg_ty(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Name(n) if self.locals.contains_key(&n.name) => None,
            Expr::Name(n) if self.slots.contains_key(&n.name) => {
                if self.aggs.contains(&n.name) { self.ptrs.get(&n.name).cloned() } else { None }
            }
            Expr::Name(n) => match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                Some(DeclKind::Static(s)) => self.agg_decl_ty(&s.ty),
                _ => None,
            },
            Expr::Unary { op: UnOp::Deref, operand, .. } => {
                self.pointee_of(operand).filter(|t| self.is_struct(t))
            }
            Expr::Call { callee, .. } => {
                let Expr::Name(n) = &**callee else { return None };
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Fn(f)) => f.ret.as_ref().and_then(|t| self.agg_decl_ty(t)),
                    _ => None,
                }
            }
            Expr::Literal { ty, .. } => self.is_struct(&ty.name).then(|| ty.name.clone()),
            Expr::Field { .. } | Expr::Index { .. } => {
                if let Some((_, _, t)) = self.local_path(e) {
                    return self.is_struct(&t).then_some(t);
                }
                self.place_ty(e)
                    .filter(|t| !t.array && self.is_struct(&t.ty))
                    .map(|t| t.ty)
            }
            _ => None,
        }
    }

    /// the union `e` is a word of, when it is one
    fn union_ty(&self, e: &Expr) -> Option<String> {
        let is_union = |t: &str| matches!(self.decls.get(t).map(|d| &d.kind), Some(DeclKind::Union(_)));
        match e {
            Expr::Name(n) if self.locals.contains_key(&n.name) => None,
            Expr::Name(n) if self.slots.contains_key(&n.name) => {
                self.vals.get(&n.name).filter(|t| is_union(t)).cloned()
            }
            Expr::Call { callee, .. } => {
                let Expr::Name(n) = &**callee else { return None };
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Fn(f)) => f
                        .ret
                        .as_ref()
                        .filter(|t| t.pointee.is_none() && !t.is_array() && is_union(&t.name.name))
                        .map(|t| t.name.name.clone()),
                    _ => None,
                }
            }
            Expr::Name(_) | Expr::Field { .. } | Expr::Index { .. } if self.is_static_place(e) => {
                self.place_ty(e).filter(|t| !t.array && is_union(&t.ty)).map(|t| t.ty)
            }
            _ => None,
        }
    }

    /// `$d0` = the address of the struct `e` (see `agg_ty`). A call or a
    /// literal builds its struct in a fresh space of the frame. Uses every
    /// register.
    fn agg_addr(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        match e {
            Expr::Literal { ty, fields, span } => {
                let (words, narrow) = self.literal_layout(ty, fields)?;
                let r = self.alloc_frame(words.len() as u32, span, &format!("a `{}` struct literal", ty.name))?;
                let base = (r + self.pushed) * 4;
                self.store_words(&words, &narrow, &Dest::Stack(base), out)?;
                self.frame_addr("$d0", r, out);
                Ok(())
            }
            Expr::Call { callee, args, span } => self.call_expr(callee, args, span, out),
            Expr::Unary { op: UnOp::Deref, operand, .. } => self.load_value(operand, out),
            Expr::Name(n) if self.slots.contains_key(&n.name) => self.load_value(e, out),
            Expr::Field { .. } | Expr::Index { .. } if self.local_path(e).is_some() => {
                let (slot, off, _) = self.local_path(e).unwrap();
                self.slot_addr(slot, out);
                out.push("load32 $d0, $d1".into());
                if off > 0 {
                    out.push(format!("addimm32 $d0, {off}"));
                }
                Ok(())
            }
            _ => {
                let (name, offset, _, _, idx) = self.place_of(e)?;
                if idx.is_empty() {
                    let at = if offset == 0 { name } else { format!("{name} + {offset}") };
                    out.push(format!("movimm32 $d0, {at}"));
                    Ok(())
                } else {
                    self.dyn_addr(&name, offset, &idx, out)
                }
            }
        }
    }

    /// reserve `words` words of the frame for `what`, returning the first
    /// slot. Only a plain fn has a frame: in a `nude` or `thin` fn nothing
    /// may live on the stack across statements, so this is an error there.
    fn alloc_frame(&mut self, words: u32, span: &Span, what: &str) -> Res<u32> {
        if !self.plain {
            return self.fail(span, format!("a `nude` or `thin` fn has no frame to hold {what}"));
        }
        let slot = self.frame;
        self.frame += words;
        Ok(slot)
    }

    /// `reg` = the address of frame word `slot`
    fn frame_addr(&self, reg: &str, slot: u32, out: &mut Vec<String>) {
        out.push(format!("mov32 {reg}, $sp"));
        let off = (slot + self.pushed) * 4;
        if off > 0 {
            out.push(format!("add {reg}, {off}"));
        }
    }

    /// copy `words` words from the address in `$d0` to the one in `$d1`,
    /// front to back (a struct is only ever copied onto itself or a disjoint
    /// one of the same type). Unrolled when short, else a loop on `$d3`.
    /// Clobbers `$d0`-`$d3`.
    fn copy_words(&mut self, words: u32, out: &mut Vec<String>) {
        if words <= 8 {
            for i in 0..words {
                out.push("load32 $d2, $d0".into());
                out.push("store32 $d1, $d2".into());
                if i + 1 < words {
                    out.push("addimm32 $d0, 4".into());
                    out.push("addimm32 $d1, 4".into());
                }
            }
            return;
        }
        self.labels += 1;
        let top = format!(".cp{}", self.labels);
        out.push(format!("movimm32 $d3, {words}"));
        out.push(format!("{top}:"));
        out.push("load32 $d2, $d0".into());
        out.push("store32 $d1, $d2".into());
        out.push("addimm32 $d0, 4".into());
        out.push("addimm32 $d1, 4".into());
        out.push("subimm32 $d3, 1".into());
        out.push("neimm32 $d3, 0".into());
        out.push(format!("cjump {top}"));
    }

    /// the address of a struct place that is known at link time
    fn const_agg_addr(&mut self, e: &'a Expr) -> Res<Option<String>> {
        if !self.is_static_place(e) {
            return Ok(None);
        }
        let (name, offset, _, _, idx) = self.place_of(e)?;
        if !idx.is_empty() {
            return Ok(None);
        }
        Ok(Some(if offset == 0 { name } else { format!("{name} + {offset}") }))
    }

    /// `target = value` for two structs: the words of `value` are copied over
    /// those of `target`. The source address is found first and waits on the
    /// stack while the target's is (unless one of them is a plain static).
    fn assign_agg(&mut self, target: &'a Expr, value: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let tty = self.agg_ty(target).unwrap();
        let vty = match self.agg_ty(value) {
            Some(t) => t,
            None => {
                return self.fail(
                    value.span(),
                    format!("`{}` is a `{tty}`, it can only be assigned a `{tty}`", self.describe(target)),
                );
            }
        };
        if vty != tty {
            return self.fail(
                value.span(),
                format!("`{}` is a `{tty}`, the value is a `{vty}`", self.describe(target)),
            );
        }
        let size = self.agg_size(&tty, target.span())?;
        if let Some(at) = self.const_agg_addr(target)? {
            self.agg_addr(value, out)?;
            out.push(format!("movimm32 $d1, {at}"));
        } else if let Some(at) = self.const_agg_addr(value)? {
            self.agg_addr(target, out)?;
            out.push("mov32 $d1, $d0".into());
            out.push(format!("movimm32 $d0, {at}"));
        } else {
            self.agg_addr(value, out)?;
            self.push_d0(out);
            self.agg_addr(target, out)?;
            out.push("mov32 $d1, $d0".into());
            out.push("mov32 $d2, $sp".into());
            out.push("load32 $d0, $d2".into());
            out.push("add $sp, 4".into());
            self.pushed -= 1;
        }
        self.copy_words(size / 4, out);
        Ok(())
    }

    // ---- fn bodies ----

    fn fn_block(&mut self, b: &'a Block, out: &mut Vec<String>) -> Res<()> {
        let mut ok = true;
        // a `let` is visible to the end of its block
        let outer = self.slots.clone();
        for s in &b.stmts {
            ok &= self.fn_stmt(s, out).is_ok();
        }
        self.slots = outer;
        ok.then_some(()).ok_or(Abort)
    }

    /// `return [value]`: in a plain fn the value goes in `$d0` and control
    /// jumps to the shared epilogue; in a `thin` fn a bare `return` is a `ret`
    fn return_stmt(
        &mut self,
        value: Option<&'a Expr>,
        span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let f = self.cur_fn.expect("return outside a fn");
        if f.nude.is_some() {
            return self.fail(span, "`return` is not allowed in a `nude` fn");
        }
        if f.thin.is_some() {
            if let Some(v) = value {
                return self.fail(
                    v.span(),
                    "a `thin` fn returns no value, use a bare `return`",
                );
            }
            out.push("ret".into());
            return Ok(());
        }
        match (value, &f.ret) {
            (Some(v), Some(rt)) if self.agg_decl_ty(rt).is_some() => {
                let st = self.agg_decl_ty(rt).unwrap();
                match self.agg_ty(v) {
                    Some(t) if t == st => {}
                    Some(t) => {
                        return self.fail(v.span(), format!("this fn returns a `{st}`, found a `{t}`"));
                    }
                    None => {
                        return self.fail(v.span(), format!("this fn returns a `{st}`, it needs a struct value"));
                    }
                }
                let size = self.agg_size(&st, v.span())?;
                let ret = self.slots[RET_SLOT];
                if let Expr::Literal { ty, fields, .. } = v {
                    let (words, narrow) = self.literal_layout(ty, fields)?;
                    self.store_words(&words, &narrow, &Dest::Local(ret, 0), out)?;
                } else {
                    self.agg_addr(v, out)?;
                    self.slot_addr(ret, out);
                    out.push("load32 $d1, $d1".into());
                    self.copy_words(size / 4, out);
                }
                // the caller is also given the address
                self.slot_addr(ret, out);
                out.push("load32 $d0, $d1".into());
            }
            (Some(v), Some(rt)) => {
                if let Some(sig) = &rt.sig {
                    self.check_fn_value(sig, v);
                }
                self.load_value(v, out)?
            }
            (Some(v), None) => {
                return self.fail(v.span(), "this fn has no return type, so it cannot return a value");
            }
            (None, Some(_)) => {
                return self.fail(span, "this fn has a return type, so `return` needs a value");
            }
            (None, None) => {}
        }
        let label = match &self.ret_label {
            Some(l) => l.clone(),
            None => {
                self.labels += 1;
                let l = format!(".ret{}", self.labels);
                self.ret_label = Some(l.clone());
                l
            }
        };
        out.push(format!("jump {label}"));
        Ok(())
    }

    /// `let name = value`: a new stack slot holding `value`. A `let` that
    /// fails still declares `name`, so its later uses are not reported as
    /// unknown names.
    fn let_stmt(&mut self, name: &Ident, ty: Option<&TypeRef>, value: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let r = self.let_stmt_inner(name, ty, value, out);
        if r.is_err() && !self.slots.contains_key(&name.name) {
            self.slots.insert(name.name.clone(), self.frame);
            if self.plain {
                self.frame += 1;
            }
            self.vals.remove(&name.name);
            self.ptrs.remove(&name.name);
            self.aggs.remove(&name.name);
            self.fnsigs.remove(&name.name);
        }
        r
    }

    /// `let name: T = value`: `T` must be a type a local can hold, and `value`
    /// must fit it. Allowed leniencies: any int expression into a pointer
    /// (warned when it is a nonzero constant, like an assignment), any int
    /// expression into a union word, `ptr opaque` to or from any `ptr T`.
    fn check_let_type(&mut self, ty: &TypeRef, value: &Expr) -> Res<()> {
        if ty.sig.is_some() && ty.pointee.is_none() && !ty.is_array() {
            self.check_pointee(ty)?;
            let sig = ty.sig.as_ref().unwrap();
            let before = self.diags.len();
            self.check_fn_value(sig, value);
            return if self.diags.len() > before { Err(Abort) } else { Ok(()) };
        }
        let found = |c: &Self| -> String {
            if let Some(t) = c.agg_ty(value) {
                return t;
            }
            if let Expr::Literal { ty, .. } = value {
                return ty.name.clone();
            }
            match c.pointee_of(value) {
                Some(p) => format!("ptr {p}"),
                None => match c.union_ty(value) {
                    Some(u) => u,
                    None => "an int".into(),
                },
            }
        };
        let want = Self::type_text(ty);
        let mismatch = |c: &mut Self| -> Res<()> {
            let f = found(c);
            c.fail(value.span(), format!("expected a `{want}`, found {f}"))
        };
        let is_agg = self.agg_ty(value).is_some()
            || matches!(value, Expr::Literal { ty: l, .. } if self.is_struct(&l.name));
        if ty.is_array() {
            return self.fail(&ty.span, "a local cannot be an array, hold a pointer to it");
        }
        if let Some(p) = &ty.pointee {
            self.check_pointee(ty)?;
            if is_agg {
                return mismatch(self);
            }
            if let Some(q) = self.pointee_of(value) {
                if p.name.name != q && p.name.name != "opaque" && q != "opaque" {
                    return mismatch(self);
                }
            } else if self.union_ty(value).is_some() {
                return mismatch(self);
            } else if !matches!(value, Expr::Cast { .. }) {
                self.check_ptr_assign_ty(value);
            }
            return Ok(());
        }
        let n = ty.name.name.as_str();
        if self.is_struct(n) {
            let ok = match value {
                Expr::Literal { ty: l, .. } => l.name == n,
                _ => self.agg_ty(value).as_deref() == Some(n),
            };
            return if ok { Ok(()) } else { mismatch(self) };
        }
        self.type_bits(ty)?;
        if is_agg || self.pointee_of(value).is_some() {
            return mismatch(self);
        }
        if matches!(self.decls.get(n).map(|d| &d.kind), Some(DeclKind::Union(_))) {
            if let Some(u) = self.union_ty(value)
                && u != n
            {
                return mismatch(self);
            }
        } else if self.union_ty(value).is_some() {
            // a union word into a plain int is a mismatch: name the union
            return mismatch(self);
        }
        Ok(())
    }

    /// `let p: ptr T = 0x1000`: an int constant into a pointer without a cast
    fn check_ptr_assign_ty(&mut self, value: &Expr) {
        if !self.is_runtime(value) && self.quiet_const_int(value).is_some_and(|v| v != 0) {
            self.warn(
                value.span(),
                "an int is assigned to a pointer without a cast",
                "write `x as ptr T` (or `null` for 0) to say the int is an address",
            );
        }
    }

    /// the source spelling of a type
    fn type_text(t: &TypeRef) -> String {
        if let Some(sig) = &t.sig
            && t.pointee.is_none()
            && !t.is_array()
        {
            return Self::sig_text(sig);
        }
        match (&t.pointee, t.is_array()) {
            (Some(p), false) => format!("ptr {}", Self::type_text(p)),
            (_, true) => format!("[{} {}]", "N", t.name.name),
            _ => t.name.name.clone(),
        }
    }

    fn let_stmt_inner(&mut self, name: &Ident, ty: Option<&TypeRef>, value: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        if !self.plain {
            return self.fail(
                &name.span,
                "`let` is only allowed in a plain fn, not a `nude` or `thin` one",
            );
        }
        if let Some(ty) = ty {
            self.check_let_type(ty, value)?;
        }
        if let Expr::Literal { ty, fields, .. } = value
            && self.is_struct(&ty.name)
        {
            return self.let_literal(name, ty, fields, out);
        }
        if let Some(ty) = self.agg_ty(value) {
            return self.let_agg(name, ty, value, out);
        }
        if let Expr::Literal { .. } = value
            && self.is_runtime(value)
        {
            // a `let` of a union literal still needs its fields known at compile time
            let scope = self.locals.clone();
            self.eval(value, &scope)?;
        }
        // the value is read before the name exists, so `let x = x` sees the old `x`
        self.load_value(value, out)?;
        let pointee = match value {
            // `&place` points to the place's type
            Expr::Ref { place, .. } => match self.local_ref(place) {
                Some((_, _, ty)) => Some(ty),
                None => Some(self.place_of(place)?.2),
            },
            _ => self.pointee_of(value),
        };
        let mut word_ty = self.word_type_of(value).or_else(|| self.union_ty(value));
        let mut fsig = self.sig_of(value);
        let mut pointee = pointee;
        if let Some(t) = ty {
            // the annotation fixes the type of the local
            pointee = t.pointee.as_ref().map(|p| p.name.name.clone());
            word_ty = (t.pointee.is_none()
                && t.sig.is_none()
                && matches!(self.decls.get(t.name.name.as_str()).map(|d| &d.kind), Some(DeclKind::Union(_))))
            .then(|| t.name.name.clone());
            fsig = if t.pointee.is_none() { t.sig.as_deref().cloned() } else { None };
        }
        let slot = self.alloc_frame(1, &name.span, &format!("the local `{}`", name.name))?;
        self.slots.insert(name.name.clone(), slot);
        self.aggs.remove(&name.name);
        match fsig {
            Some(s) => self.fnsigs.insert(name.name.clone(), s),
            None => self.fnsigs.remove(&name.name),
        };
        match word_ty {
            Some(t) => self.vals.insert(name.name.clone(), t),
            None => self.vals.remove(&name.name),
        };
        match pointee {
            Some(p) => self.ptrs.insert(name.name.clone(), p),
            None => self.ptrs.remove(&name.name),
        };
        self.slot_addr(slot, out);
        out.push("store32 $d1, $d0".into());
        Ok(())
    }

    /// `let name = value` of a struct: the words of `value` are copied into
    /// the frame, right after the slot of `name`, which holds their address
    /// (the same as `let_literal`). A call has built its result in a space of
    /// this frame already, which `name` takes over.
    fn let_agg(&mut self, name: &Ident, ty: String, value: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let size = self.agg_size(&ty, value.span())?;
        // the value is read before the name exists, like any `let`
        self.agg_addr(value, out)?;
        let what = format!("the local `{}`", name.name);
        // a call built its result in the frame already: only the slot is new
        let call = matches!(value, Expr::Call { .. });
        let slot = self.alloc_frame(if call { 1 } else { 1 + size / 4 }, &name.span, &what)?;
        if !call {
            self.frame_addr("$d1", slot + 1, out);
            self.copy_words(size / 4, out);
            self.frame_addr("$d0", slot + 1, out);
        }
        self.slot_addr(slot, out);
        out.push("store32 $d1, $d0".into());
        self.slots.insert(name.name.clone(), slot);
        self.ptrs.insert(name.name.clone(), ty);
        self.vals.remove(&name.name);
        self.fnsigs.remove(&name.name);
        self.aggs.insert(name.name.clone());
        Ok(())
    }

    /// `for i : a < b { body }`: `i` is a new slot set to `a`; each pass tests
    /// `cond` (`i < b`, unsigned, `b` re-evaluated), runs the body, adds 1 to `i`
    fn for_range(
        &mut self,
        var: &Ident,
        start: &'a Expr,
        cond: &'a Expr,
        body: &'a Block,
        out: &mut Vec<String>,
    ) -> Res<()> {
        if !self.plain {
            return self.fail(
                &var.span,
                "`for i : a < b` is only allowed in a plain fn, not a `nude` or `thin` one",
            );
        }
        let outer = self.slots.clone();
        self.let_stmt(var, None, start, out)?;
        let slot = self.slots[&var.name];
        self.labels += 1;
        let top = format!(".for{}", self.labels);
        let end = format!("{top}.end");
        out.push(format!("{top}:"));
        let Expr::Binary { op, lhs, rhs, .. } = cond else {
            unreachable!()
        };
        if self.compare_flag(*op, lhs, rhs, true, out)? {
            out.push(format!("cjump {end}"));
        } else {
            out.push(format!("cjump {top}.body"));
            out.push(format!("jump {end}"));
            out.push(format!("{top}.body:"));
        }
        self.loops.push(end.clone());
        self.conts.push(format!("{top}.next"));
        let r = self.fn_block(body, out);
        self.conts.pop();
        self.loops.pop();
        out.push(format!("{top}.next:"));
        out.push("movimm32 $d0, 1".into());
        self.slot_addr(slot, out);
        out.push("load32 $d2, $d1".into());
        out.push("add32 $d2, $d0".into());
        out.push("store32 $d1, $d2".into());
        out.push(format!("jump {top}"));
        out.push(format!("{end}:"));
        self.slots = outer;
        r
    }

    /// `target += value`, for a `let` local or a static
    /// `target op= value`: load the target, apply `op` with the value, store
    /// it back. `ptr T += n` and `-= n` count in whole `T`s; `*=` needs a
    /// compile-time power of two (the ISA has no multiply).
    fn op_assign(
        &mut self,
        op: BinOp,
        target: &'a Expr,
        value: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let sym = match op {
            BinOp::Add => "+=",
            BinOp::Sub => "-=",
            BinOp::Mul => "*=",
            BinOp::BitAnd => "&=",
            BinOp::BitOr => "|=",
            BinOp::BitXor => "^=",
            BinOp::Shl => "<<=",
            _ => ">>=",
        };
        let slot = self.local_slot(target);
        let mut bits = 32;
        let mut dynamic = None;
        let addr = match slot {
            Some(_) => None,
            None => {
                let loc = self.place_loc(target)?;
                if let Some(f) = &loc.field {
                    return self.fail(
                        target.span(),
                        format!(
                            "`{sym}` does not work on the bit-field `{}`, assign `field = field {} value`",
                            f.name,
                            &sym[..sym.len() - 1]
                        ),
                    );
                }
                bits = loc.bits;
                if !loc.idx.is_empty() {
                    dynamic = Some((loc.name.clone(), loc.offset, loc.idx.clone()));
                }
                Some(loc.addr())
            }
        };
        let combine = self.combine_inst(op, target, value, out)?;
        if let Some((name, offset, idx)) = dynamic {
            // the value waits in `$d3` while the address is computed
            out.push("mov32 $d3, $d0".into());
            self.dyn_addr(&name, offset, &idx, out)?;
            out.push("mov32 $d1, $d0".into());
            out.push(format!("{} $d2, $d1", load_inst(bits)));
            out.push(combine.replace("$d0", "$d3"));
            out.push(format!("{} $d1, $d2", store_inst(bits)));
            return Ok(());
        }
        match (slot, addr) {
            (Some(slot), _) => self.slot_addr(slot, out),
            (None, Some(addr)) => out.push(format!("movimm32 $d1, {addr}")),
            (None, None) => unreachable!(),
        }
        out.push(format!("{} $d2, $d1", load_inst(bits)));
        out.push(combine);
        out.push(format!("{} $d1, $d2", store_inst(bits)));
        Ok(())
    }

    /// Load `value` into `$d0` (unless `*=`, which is a shift by a constant)
    /// and give the instruction that applies `op` to `$d2`, the target's word.
    fn combine_inst(
        &mut self,
        op: BinOp,
        target: &'a Expr,
        value: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<String> {
        if op == BinOp::Mul {
            let k = self
                .const_int(value)
                .filter(|n| *n > 0 && (*n as u128).is_power_of_two());
            return match k {
                Some(n) => Ok(format!("shlimm $d2, {}", n.trailing_zeros())),
                None => self.fail(
                    value.span(),
                    "`*=` needs a compile-time power of two on the right (the ISA has no multiply)",
                ),
            };
        }
        self.load_value(value, out)?;
        if matches!(op, BinOp::Add | BinOp::Sub)
            && let Some(t) = self.pointee_of(target)
        {
            self.scale_d0(&t, value.span(), out)?;
        }
        let ins = match op {
            BinOp::Add => "add32",
            BinOp::Sub => "sub32",
            BinOp::BitAnd => "and32",
            BinOp::BitOr => "or32",
            BinOp::BitXor => "xor32",
            BinOp::Shl => "shl32",
            _ => "shr32",
        };
        Ok(format!("{ins} $d2, $d0"))
    }

    /// `deref ptr op= value`
    fn deref_op_assign(
        &mut self,
        op: BinOp,
        operand: &'a Expr,
        value: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let bits = self.deref_bits(operand)?;
        self.load_value(operand, out)?;
        // the pointer waits on the stack while the value loads
        self.push_d0(out);
        let combine = self.combine_inst(op, operand, value, out)?;
        out.push("mov32 $d1, $sp".into());
        out.push("load32 $d1, $d1".into());
        out.push("add $sp, 4".into());
        self.pushed -= 1;
        out.push(format!("{} $d2, $d1", load_inst(bits)));
        out.push(combine);
        out.push(format!("{} $d1, $d2", store_inst(bits)));
        Ok(())
    }

    /// the slot `e` names, if it is a `let` local
    fn local_slot(&self, e: &Expr) -> Option<u32> {
        match e {
            Expr::Name(n) if !self.locals.contains_key(&n.name) => {
                self.slots.get(&n.name).copied()
            }
            _ => None,
        }
    }

    /// the slot of the local at the root of `local` or `local.a.b`
    fn local_slot_root(&self, e: &Expr) -> Option<u32> {
        self.local_slot(e).or_else(|| self.local_path(e).map(|p| p.0))
    }

    /// `&local` of a local that owns a struct, or `&local.a.b`: the slot of the
    /// local, the byte offset into the struct and the type there
    fn local_ref(&self, place: &Expr) -> Option<(u32, u32, String)> {
        if let Expr::Name(n) = place
            && self.aggs.contains(&n.name)
            && !self.locals.contains_key(&n.name)
        {
            return Some((*self.slots.get(&n.name)?, 0, self.ptrs.get(&n.name)?.clone()));
        }
        self.local_path(place)
    }

    /// the type a pointer-valued `e` points to, if it is a `ptr T` static or a
    /// `let` local known to hold one
    fn pointee_of(&self, e: &Expr) -> Option<String> {
        if let Expr::Cast { ty, .. } = e {
            return Self::cast_pointee(ty);
        }
        if let Expr::Binary { .. } = e {
            return match self.ptr_kind(e) {
                PtrKind::Ptr(p) => p,
                PtrKind::Int => None,
            };
        }
        if let Expr::Call { callee, .. } = e
            && let Expr::Name(n) = &**callee
            && let Some(DeclKind::Fn(f)) = self.decls.get(n.name.as_str()).map(|d| &d.kind)
        {
            return f.ret.as_ref()?.pointee.as_ref().map(|p| p.name.name.clone());
        }
        if let Expr::Index { .. } | Expr::Field { .. } = e {
            return self.ptr_place_pointee(e);
        }
        let Expr::Name(n) = e else { return None };
        if self.locals.contains_key(&n.name) {
            return None;
        }
        if self.slots.contains_key(&n.name) {
            return self.ptrs.get(&n.name).cloned();
        }
        match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
            Some(DeclKind::Static(s)) if s.ty.len.is_none() => {
                s.ty.pointee.as_ref().map(|p| p.name.name.clone())
            }
            _ => None,
        }
    }

    /// the `let` local at the root of a `local.a.b` place, if it holds a pointer
    fn local_field_root(&self, target: &Expr) -> Option<u32> {
        let Expr::Field { .. } = target else {
            return None;
        };
        let mut root = target;
        while let Expr::Field { base, name, .. } = root {
            // `p.$size` is a property, not a read
            if name.name.starts_with('$') {
                return None;
            }
            root = base;
        }
        let slot = self.local_slot(root)?;
        let Expr::Name(n) = root else { return None };
        (self.ptrs.contains_key(&n.name) || self.vals.contains_key(&n.name)).then_some(slot)
    }

    /// the type a `let` local's word is read as: a pointee for a pointer
    /// local, the type itself for a local that holds a word of a union
    fn local_root_ty(&self, name: &str) -> Option<(String, bool)> {
        match (self.ptrs.get(name), self.vals.get(name)) {
            (Some(t), _) => Some((t.clone(), true)),
            (None, Some(t)) => Some((t.clone(), false)),
            _ => None,
        }
    }

    /// the type of the word `deref e` reads, if `e` is a `ptr T` of a known
    /// non-struct `T` (a struct is more than a word)
    fn word_type_of(&self, e: &Expr) -> Option<String> {
        let Expr::Unary {
            op: UnOp::Deref,
            operand,
            ..
        } = e
        else {
            return None;
        };
        let t = self.pointee_of(operand)?;
        (t != "opaque" && !self.is_struct(&t)).then_some(t)
    }

    /// whether `e` is `local.a.b` of a `let` local with a known type
    fn is_local_field_read(&self, e: &Expr) -> bool {
        matches!(e, Expr::Field { .. }) && self.local_field_root(e).is_some()
    }

    /// `local.a.b`, left in `$d0`. A pointer local is followed through the
    /// struct fields to a word, loaded at the width of its type (`load8`,
    /// `load16`, `load32`, zero-extended); a union bit-field is cut out of its
    /// word by `extract_bits`.
    fn load_local_field(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let slot = self.local_field_root(e).unwrap();
        let mut path = Vec::new();
        let mut root = e;
        while let Expr::Field { base, name, span } = root {
            path.push((name, span));
            root = base;
        }
        path.reverse();
        let Expr::Name(local) = root else {
            unreachable!()
        };
        let (mut ty, is_ptr) = self.local_root_ty(&local.name).unwrap();
        let mut offset = 0u32;
        let mut desc = local.name.clone();
        // a local that holds the word itself, not where it is
        let mut in_reg = !is_ptr;
        for (field, span) in path {
            match self.decls.get(ty.as_str()).map(|d| &d.kind) {
                Some(DeclKind::Struct(_)) if !in_reg => {
                    let info = self.struct_info(&ty, span)?;
                    let Some(m) = info.fields.iter().find(|x| x.name == field.name) else {
                        return self.fail(
                            &field.span,
                            format!("struct `{ty}` has no field `{}`", field.name),
                        );
                    };
                    if m.len.is_some() {
                        return self.fail(span, format!("`{desc}.{}` is an array", field.name));
                    }
                    offset += m.offset;
                    ty = m.ty.clone();
                }
                Some(DeclKind::Union(_)) => {
                    let info = self.union_info(&ty, span)?;
                    let Some(f) = info.fields.iter().find(|x| x.name == field.name) else {
                        return self.fail(
                            &field.span,
                            format!("union `{ty}` has no field `{}`", field.name),
                        );
                    };
                    if span != path_last_span(e) {
                        return self.fail(span, format!("`{desc}.{}` is a bit-field, it has no fields", field.name));
                    }
                    let (shift, width, wbits) = (f.shift, f.width, info.bits);
                    self.load_word_at(slot, in_reg, offset, wbits, out);
                    self.extract_bits(shift, width, wbits, out);
                    return Ok(());
                }
                _ => return self.fail(span, format!("`{desc}` is a `{ty}`, not a struct or union")),
            }
            in_reg = false;
            desc = format!("{desc}.{}", field.name);
        }
        if self.is_struct(&ty) {
            return self.fail(
                e.span(),
                format!("`{desc}` is a `{ty}`, read one of its fields"),
            );
        }
        let bits = self.name_bits(&ty, e.span())?;
        self.load_word_at(slot, false, offset, bits, out);
        Ok(())
    }

    /// `$d0` = the local's own word, or the `bits`-wide word `offset` bytes
    /// into what the pointer in the local points to (zero-extended). Uses `$d1`.
    fn load_word_at(
        &mut self,
        slot: u32,
        in_reg: bool,
        offset: u32,
        bits: u32,
        out: &mut Vec<String>,
    ) {
        self.slot_addr(slot, out);
        out.push("load32 $d0, $d1".into());
        if !in_reg {
            out.push("mov32 $d1, $d0".into());
            if offset > 0 {
                out.push(format!("addimm32 $d1, {offset}"));
            }
            out.push(format!("{} $d0, $d1", load_inst(bits)));
        }
    }

    /// `$d0 = ($d0 >> shift) & (2^width - 1)` for a field of a `word_bits`-wide
    /// word in `$d0` (zero-extended): `shrimm` (a logical shift), then
    /// `andimm32` unless the field reaches the top of the word, where the
    /// shift has already cleared everything above it. Only `$d0` is used.
    fn extract_bits(&mut self, shift: u32, width: u32, word_bits: u32, out: &mut Vec<String>) {
        if shift > 0 {
            out.push(format!("shrimm $d0, {shift}"));
        }
        if shift + width < word_bits {
            out.push(format!("andimm32 $d0, {}", (1u64 << width) - 1));
        }
    }

    /// `local.a.b = value`, where `local` holds a pointer to a struct (or the
    /// word of a union): a store at the field's offset from the pointer, as
    /// wide as the field's type; a union bit-field is a read-modify-write of
    /// its word, see `store_value`
    fn assign_local_field(
        &mut self,
        op: Option<BinOp>,
        target: &'a Expr,
        value: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let slot = self.local_field_root(target).unwrap();
        // the fields from the root outward
        let mut path = Vec::new();
        let mut root = target;
        while let Expr::Field { base, name, span } = root {
            path.push((name, span));
            root = base;
        }
        path.reverse();
        let Expr::Name(local) = root else {
            unreachable!()
        };
        let (mut ty, is_ptr) = self.local_root_ty(&local.name).unwrap();
        let mut offset = 0u32;
        let mut desc = local.name.clone();
        // a local that holds the word itself, not where it is
        let mut in_reg = !is_ptr;
        let mut bit_field: Option<(FieldInfo, bool)> = None;
        for (field, span) in path {
            match self.decls.get(ty.as_str()).map(|d| &d.kind) {
                Some(DeclKind::Struct(_)) if !in_reg => {
                    let info = self.struct_info(&ty, span)?;
                    let Some(m) = info.fields.iter().find(|x| x.name == field.name) else {
                        return self.fail(
                            &field.span,
                            format!("struct `{ty}` has no field `{}`", field.name),
                        );
                    };
                    if m.len.is_some() {
                        return self.fail(span, format!("`{desc}.{}` is an array", field.name));
                    }
                    offset += m.offset;
                    ty = m.ty.clone();
                }
                Some(DeclKind::Union(_)) => {
                    let info = self.union_info(&ty, span)?;
                    let Some(f) = info.fields.iter().find(|x| x.name == field.name) else {
                        return self.fail(
                            &field.span,
                            format!("union `{ty}` has no field `{}`", field.name),
                        );
                    };
                    if span != path_last_span(target) {
                        return self.fail(
                            span,
                            format!("`{desc}.{}` is a bit-field, it has no fields", field.name),
                        );
                    }
                    bit_field = Some((f.clone(), in_reg));
                }
                _ => return self.fail(span, format!("`{desc}` is a `{ty}`, not a struct or union")),
            }
            in_reg = false;
            desc = format!("{desc}.{}", field.name);
        }
        if let Some((f, in_slot)) = bit_field {
            if op.is_some() {
                return self.fail(
                    target.span(),
                    format!(
                        "a compound assignment does not work on the bit-field `{}`, assign `field = field op value`",
                        f.name
                    ),
                );
            }
            let bits = self.union_info(&ty, target.span())?.bits;
            return if in_slot {
                // the slot is a whole word whatever the union's width
                self.store_value(&Where::Slot(slot), 32, Some(&f), value, out)
            } else {
                self.store_value(&Where::Ptr(slot, offset), bits, Some(&f), value, out)
            };
        }
        if self.is_struct(&ty) {
            return self.fail(
                target.span(),
                format!("`{desc}` is a `{ty}`, assign to one of its fields"),
            );
        }
        let bits = self.name_bits(&ty, target.span())?;
        if let Some(op) = op {
            let combine = self.combine_inst(op, target, value, out)?;
            self.put_addr(&Where::Ptr(slot, offset), out);
            out.push(format!("{} $d2, $d1", load_inst(bits)));
            out.push(combine);
            out.push(format!("{} $d1, $d2", store_inst(bits)));
            return Ok(());
        }
        self.store_value(&Where::Ptr(slot, offset), bits, None, value, out)
    }

    /// is `e` a constant int, known to the compiler? (Not when it reads a
    /// local, a static, memory or calls an fn.)
    fn store_const(&mut self, e: &Expr) -> Res<Option<i128>> {
        let mut root = e;
        while let Expr::Index { base, .. } | Expr::Field { base, .. } = root {
            root = base;
        }
        let in_memory = matches!(root, Expr::Name(n) if !self.locals.contains_key(&n.name)
            && (self.slots.contains_key(&n.name)
                || matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Static(_)))));
        if in_memory || self.is_runtime(e) {
            return Ok(None);
        }
        let scope = self.locals.clone();
        Ok(match self.eval(e, &scope)? {
            Value::Int(i) => Some(i),
            _ => None,
        })
    }

    /// `load_value`, for a value about to be stored in `bits` bits
    fn load_sized(&mut self, e: &'a Expr, bits: u32, out: &mut Vec<String>) -> Res<()> {
        self.check_fits(e, bits)?;
        self.load_value(e, out)
    }

    /// a constant stored in `bits` bits must fit (a runtime value is cut to
    /// size by the store)
    fn check_fits(&mut self, e: &Expr, bits: u32) -> Res<()> {
        if bits < 32
            && let Some(i) = self.store_const(e)?
        {
            let max = (1i128 << bits) - 1;
            if !(0..=max).contains(&i) {
                return self.fail(
                    e.span(),
                    format!("{i} does not fit in {bits} bits (max {max})"),
                );
            }
        }
        Ok(())
    }

    /// the width of the word `deref e` reads or writes: that of the type `e`
    /// points to when it is known and a storage type, else a whole word
    fn deref_bits(&mut self, e: &Expr) -> Res<u32> {
        match self.pointee_of(e) {
            Some(t) if t != "opaque" && !self.is_struct(&t) => self.name_bits(&t, e.span()),
            _ => Ok(32),
        }
    }

    /// put the address a `Where` names in `$d1`
    fn put_addr(&self, w: &Where, out: &mut Vec<String>) {
        match w {
            Where::Slot(slot) => self.slot_addr(*slot, out),
            Where::Ptr(slot, offset) => {
                self.slot_addr(*slot, out);
                out.push("load32 $d1, $d1".into());
                if *offset > 0 {
                    out.push(format!("addimm32 $d1, {offset}"));
                }
            }
            Where::Static(at) => out.push(format!("movimm32 $d1, {at}")),
        }
    }

    /// Store `value` into the `bits`-wide word at `w`, or just into `field` of
    /// it. Registers: the value is computed first (it may call fns, which
    /// clobber everything), into `$d0`; then the address goes in `$d1`; a
    /// bit-field also uses `$d2` for the word. A whole word is
    /// `store8/16/32 $d1, $d0`. A bit-field is a read-modify-write: the value
    /// is cut to the field's width and shifted into place (a constant is
    /// folded, and must fit), then
    /// `load $d2, [$d1]; andimm32 $d2, !mask; or32 $d2, $d0; store $d1, $d2`
    /// so the other bits of the word are kept.
    fn store_value(
        &mut self,
        w: &Where,
        bits: u32,
        field: Option<&FieldInfo>,
        value: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let Some(f) = field.filter(|f| f.width < bits) else {
            self.load_sized(value, field.map_or(bits, |f| f.width), out)?;
            self.put_addr(w, out);
            out.push(format!("{} $d1, $d0", store_inst(bits)));
            return Ok(());
        };
        let max = (1u64 << f.width) - 1;
        self.load_field_value(f, value, out)?;
        let word = if bits == 32 { u32::MAX as u64 } else { (1u64 << bits) - 1 };
        let keep = !(max << f.shift) & word;
        self.put_addr(w, out);
        out.push(format!("{} $d2, $d1", load_inst(bits)));
        out.push(format!("andimm32 $d2, {keep}"));
        out.push("or32 $d2, $d0".into());
        out.push(format!("{} $d1, $d2", store_inst(bits)));
        Ok(())
    }

    /// whether `name` is a struct declaration
    fn is_struct(&self, name: &str) -> bool {
        matches!(
            self.decls.get(name).map(|d| &d.kind),
            Some(DeclKind::Struct(_))
        )
    }

    /// Flatten `{: Struct .field = value, ...}` into the word each 32-bit
    /// slot of the struct is set from, `words[i]` being bytes `4i..4i+4` from
    /// `base`; a word no field names stays `None`, to be zeroed. A `u8` or
    /// `u16` field goes to `narrow` as (byte offset, bits, value), stored
    /// after the words. Nested struct fields recurse into their own literal.
    fn literal_words(
        &mut self,
        ty: &Ident,
        fields: &'a [FieldInit],
        base: u32,
        words: &mut [Option<&'a Expr>],
        narrow: &mut Vec<(u32, u32, &'a Expr)>,
    ) -> Res<()> {
        let info = self.struct_info(&ty.name, &ty.span)?;
        let mut ok = true;
        let mut seen: HashSet<&str> = HashSet::new();
        for f in fields {
            let Some(m) = info.fields.iter().find(|x| x.name == f.name.name) else {
                let names: Vec<&str> = info.fields.iter().map(|x| x.name.as_str()).collect();
                self.report(
                    &f.name.span,
                    no_such(&f.name.name, &format!("struct `{}`", ty.name), &names),
                );
                ok = false;
                continue;
            };
            if !seen.insert(&f.name.name) {
                self.report(
                    &f.name.span,
                    format!("field `{}` is set twice", f.name.name),
                );
                ok = false;
                continue;
            }
            let at = base + m.offset;
            if m.len.is_some() {
                self.report(
                    &f.name.span,
                    format!(
                        "`{}.{}` is an array, a literal cannot set it (it starts zeroed), assign its elements afterwards",
                        ty.name, f.name.name
                    ),
                );
                ok = false;
            } else if self.is_struct(&m.ty) {
                match &f.value {
                    Expr::Literal {
                        ty: inner,
                        fields: inner_fields,
                        ..
                    } if inner.name == m.ty => {
                        ok &= self
                            .literal_words(inner, inner_fields, at, words, narrow)
                            .is_ok();
                    }
                    v => {
                        self.report(
                            v.span(),
                            format!(
                                "`{}.{}` is a `{}`, it needs a literal `{{: {} ...}}`",
                                ty.name, f.name.name, m.ty, m.ty
                            ),
                        );
                        ok = false;
                    }
                }
            } else {
                match self.name_bits(&m.ty, &f.name.span) {
                    Ok(32) => words[(at / 4) as usize] = Some(&f.value),
                    Ok(bits) => {
                        // a constant must fit, checked now so the error points at it
                        ok &= self.check_fits(&f.value, bits).is_ok();
                        narrow.push((at, bits, &f.value));
                    }
                    Err(Abort) => ok = false,
                }
            }
        }
        ok.then_some(()).ok_or(Abort)
    }

    /// the words and the sub-word fields of the literal `{: ty fields}`,
    /// checked: the struct must be a whole number of words
    fn literal_layout(
        &mut self,
        ty: &Ident,
        fields: &'a [FieldInit],
    ) -> Res<(Vec<Option<&'a Expr>>, Vec<(u32, u32, &'a Expr)>)> {
        let info = self.struct_info(&ty.name, &ty.span)?;
        if info.size % 4 != 0 {
            return self.fail(
                &ty.span,
                format!(
                    "struct `{}` is {} byte(s), a literal needs a multiple of 4",
                    ty.name, info.size
                ),
            );
        }
        let mut words = vec![None; (info.size / 4) as usize];
        let mut narrow = Vec::new();
        self.literal_words(ty, fields, 0, &mut words, &mut narrow)?;
        Ok((words, narrow))
    }

    /// store each word of a literal at `dest`, unset ones as zero, then the
    /// sub-word fields (`store8`/`store16`) over their zeroed words
    fn store_words(
        &mut self,
        words: &[Option<&'a Expr>],
        narrow: &[(u32, u32, &'a Expr)],
        dest: &Dest<'a>,
        out: &mut Vec<String>,
    ) -> Res<()> {
        for (i, w) in words.iter().enumerate() {
            match w {
                Some(e) => self.load_value(e, out)?,
                None => out.push("movimm32 $d0, 0".into()),
            }
            self.store_at(dest, i as i128 * 4, 32, out)?;
        }
        for (at, bits, e) in narrow {
            self.load_value(e, out)?;
            self.store_at(dest, *at as i128, *bits, out)?;
        }
        Ok(())
    }

    /// store the low `bits` bits of `$d0` `off` bytes into `dest`; uses `$d1`
    /// and, for a pointer, `$d2`
    fn store_at(&mut self, dest: &Dest<'a>, off: i128, bits: u32, out: &mut Vec<String>) -> Res<()> {
        let store = store_inst(bits);
        match dest {
            Dest::Static(name, base) => {
                let at = base + off;
                out.push(if at == 0 {
                    format!("movimm32 $d1, {name}")
                } else {
                    format!("movimm32 $d1, {name} + {at}")
                });
                out.push(format!("{store} $d1, $d0"));
            }
            Dest::Dyn(name, base, idx) => {
                // the value waits in `$d3`; the address is recomputed per store
                out.push("mov32 $d3, $d0".into());
                self.dyn_addr(name, base + off, idx, out)?;
                out.push("mov32 $d1, $d0".into());
                out.push(format!("{store} $d1, $d3"));
            }
            Dest::Stack(base) => {
                out.push("mov32 $d1, $sp".into());
                let at = *base as i128 + off;
                if at > 0 {
                    out.push(format!("add $d1, {at}"));
                }
                out.push(format!("{store} $d1, $d0"));
            }
            Dest::Local(slot, base) => {
                out.push("mov32 $d2, $d0".into());
                self.slot_addr(*slot, out);
                out.push("load32 $d1, $d1".into());
                let at = *base as i128 + off;
                if at > 0 {
                    out.push(format!("add $d1, {at}"));
                }
                out.push(format!("{store} $d1, $d2"));
            }
            Dest::Ptr(p) => {
                out.push("mov32 $d2, $d0".into());
                self.load_value(p, out)?;
                out.push("mov32 $d1, $d0".into());
                if off > 0 {
                    out.push(format!("add $d1, {off}"));
                }
                out.push(format!("{store} $d1, $d2"));
            }
        }
        Ok(())
    }

    /// `let name = {: Struct ...}`: the struct's words are reserved in the
    /// frame, right after the slot of `name`, which holds their address
    fn let_literal(
        &mut self,
        name: &Ident,
        ty: &'a Ident,
        fields: &'a [FieldInit],
        out: &mut Vec<String>,
    ) -> Res<()> {
        let (words, narrow) = self.literal_layout(ty, fields)?;
        let slot = self.alloc_frame(1 + words.len() as u32, &name.span, &format!("the local `{}`", name.name))?;
        // the fields are read before the name exists, like any `let`
        self.store_words(&words, &narrow, &Dest::Stack((slot + 1) * 4), out)?;
        out.push("mov32 $d0, $sp".into());
        out.push(format!("add $d0, {}", (slot + 1) * 4));
        self.slot_addr(slot, out);
        out.push("store32 $d1, $d0".into());
        self.slots.insert(name.name.clone(), slot);
        self.ptrs.insert(name.name.clone(), ty.name.clone());
        self.vals.remove(&name.name);
        self.aggs.insert(name.name.clone());
        Ok(())
    }

    /// `place = {: Struct ...}` or `*ptr = {: Struct ...}`: store the words
    /// into the static place, or where the pointer points
    fn assign_literal(
        &mut self,
        target: &'a Expr,
        ty: &'a Ident,
        fields: &'a [FieldInit],
        out: &mut Vec<String>,
    ) -> Res<()> {
        let dest = match target {
            Expr::Unary {
                op: UnOp::Deref,
                operand,
                ..
            } => match self.pointee_of(operand) {
                Some(p) if p == ty.name => Dest::Ptr(operand),
                Some(p) => {
                    return self.fail(
                        target.span(),
                        format!("`{}` points to `{p}`, not `{}`", self.describe(operand), ty.name),
                    );
                }
                None => {
                    return self.fail(
                        target.span(),
                        "cannot tell what the pointer points to, it must be a `ptr` to the literal's struct",
                    );
                }
            },
            _ if self.agg_ty(target).is_some() && self.local_slot_root(target).is_some() => {
                let t = self.agg_ty(target).unwrap();
                if t != ty.name {
                    return self.fail(
                        target.span(),
                        format!("`{}` is a `{t}`, it cannot hold this `{}` literal", self.describe(target), ty.name),
                    );
                }
                let (slot, off) = match self.local_path(target) {
                    Some((slot, off, _)) => (slot, off),
                    None => (self.local_slot(target).unwrap(), 0),
                };
                Dest::Local(slot, off)
            }
            _ if self.local_slot(target).is_some() => {
                return self.fail(
                    target.span(),
                    format!(
                        "`{}` is a local, a struct literal can be stored to a static or `*ptr`, or start a `let`",
                        self.describe(target)
                    ),
                );
            }
            _ => {
                let (name, offset, t, len, idx) = self.place_of(target)?;
                let desc = self.describe(target);
                if len.is_some() || t != ty.name {
                    return self.fail(
                        target.span(),
                        format!("`{desc}` is not a `{}`, it cannot hold this literal", ty.name),
                    );
                }
                if idx.is_empty() { Dest::Static(name, offset) } else { Dest::Dyn(name, offset, idx) }
            }
        };
        let (words, narrow) = self.literal_layout(ty, fields)?;
        self.store_words(&words, &narrow, &dest, out)
    }

    /// put the address of stack slot `slot` in `$d1`
    fn slot_addr(&self, slot: u32, out: &mut Vec<String>) {
        out.push("mov32 $d1, $sp".into());
        let off = slot + self.pushed;
        if off > 0 {
            out.push(format!("add $d1, {}", off * 4));
        }
    }

    /// put the value of `e` in `$d0`: a compile-time int or address, a data
    /// register, or a `let` local. Clobbers `$d1` for a local.
    fn load_value(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        if let Expr::Call { callee, args, span } = e {
            return self.call_expr(callee, args, span, out);
        }
        // `x as T`: no code but a mask for `u8`/`u16`, the type is static
        if let Expr::Cast { expr, ty, .. } = e {
            let to = self.cast_target(ty)?;
            self.check_cast_source(expr)?;
            if self.is_runtime(expr) {
                self.load_value(expr, out)?;
                if let CastTo::Int(bits) = to
                    && bits < 32
                {
                    out.push(format!("andimm32 $d0, {}", (1u64 << bits) - 1));
                }
                return Ok(());
            }
        }
        // `deref ptr`: load the pointer, then the word it points to
        if let Expr::Unary {
            op: UnOp::Deref,
            operand,
            ..
        } = e
        {
            self.load_value(operand, out)?;
            let bits = self.deref_bits(operand)?;
            out.push("mov32 $d1, $d0".into());
            out.push(format!("{} $d0, $d1", load_inst(bits)));
            return Ok(());
        }
        if let Expr::Unary { op: UnOp::Neg, operand, span } = e
            && self.is_runtime(operand)
        {
            return self.fail_note(
                span,
                "unary `-` is only for compile-time values, not a runtime one",
                "negate at runtime with a subtraction: `0 - x`",
            );
        }
        if let Expr::Unary {
            op: UnOp::Not,
            operand,
            ..
        } = e
            && self.is_runtime(operand)
        {
            // `!x`: 1 if `x` is zero, else 0
            self.load_value(operand, out)?;
            out.push("z $d0".into());
            return self.flag_to_d0(false, out);
        }
        if let Expr::Unary {
            op: UnOp::BitNot,
            operand,
            ..
        } = e
            && self.is_runtime(operand)
        {
            self.load_value(operand, out)?;
            out.push("xorimm32 $d0, 4294967295".into());
            return Ok(());
        }
        if let Expr::Binary { .. } = e
            && self.is_runtime(e)
        {
            return self.runtime_binary(e, out);
        }
        if let Expr::Literal { ty, fields, .. } = e
            && self.is_runtime(e)
        {
            return self.runtime_union_literal(ty, fields, out);
        }
        // `&place`: the address of a place in a static, computed at runtime
        // when it has a runtime index
        if let Expr::Ref { place, .. } = e {
            if let Some((slot, off, _)) = self.local_ref(place) {
                self.slot_addr(slot, out);
                out.push("load32 $d0, $d1".into());
                if off > 0 {
                    out.push(format!("addimm32 $d0, {off}"));
                }
                return Ok(());
            }
            let (name, offset, _, len, idx) = self.place_of(place)?;
            if len.is_some() {
                let desc = self.describe(place);
                return self.fail(e.span(), format!("`{desc}` is an array, index it first"));
            }
            if idx.is_empty() {
                let at = if offset == 0 { name } else { format!("{name} + {offset}") };
                out.push(format!("movimm32 $d0, {at}"));
                return Ok(());
            }
            return self.dyn_addr(&name, offset, &idx, out);
        }
        // a fn's name as a value is its address, like `@name`
        if let Expr::Name(n) = e
            && !self.locals.contains_key(&n.name)
            && !self.slots.contains_key(&n.name)
            && matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Fn(_)))
        {
            out.push(format!("movimm32 $d0, {}", n.name));
            return Ok(());
        }
        if let Some(slot) = self.local_slot(e) {
            self.slot_addr(slot, out);
            out.push("load32 $d0, $d1".into());
            return Ok(());
        }
        if self.is_local_field_read(e) {
            return self.load_local_field(e, out);
        }
        // a word of a static is read from memory
        let is_static = match e {
            Expr::Name(n) => matches!(
                self.decls.get(n.name.as_str()).map(|d| &d.kind),
                Some(DeclKind::Static(_))
            ),
            Expr::Index { .. } | Expr::Field { .. } => true,
            _ => false,
        };
        if is_static && !matches!(e, Expr::Name(n) if self.locals.contains_key(&n.name)) {
            let loc = self.place_loc(e)?;
            if loc.idx.is_empty() {
                out.push(format!("movimm32 $d1, {}", loc.addr()));
            } else {
                self.dyn_addr(&loc.name, loc.offset, &loc.idx, out)?;
                out.push("mov32 $d1, $d0".into());
            }
            out.push(format!("{} $d0, $d1", load_inst(loc.bits)));
            if let Some(f) = &loc.field {
                self.extract_bits(f.shift, f.width, loc.bits, out);
            }
            return Ok(());
        }
        let scope = self.locals.clone();
        match self.eval(e, &scope)? {
            Value::Reg(r) => {
                if r != "d0" {
                    out.push(format!("mov32 $d0, ${r}"));
                }
                Ok(())
            }
            Value::Int(_) | Value::Addr(..) | Value::Link(_) => {
                let v = self.mem_const(e)?;
                out.push(format!("movimm32 $d0, {v}"));
                Ok(())
            }
            v => self.fail(
                e.span(),
                format!(
                    "the value must be an int, a data register or a local, found {}",
                    v.type_name()
                ),
            ),
        }
    }

    /// does `e` read a local, a static's word or memory, so it is computed when
    /// the program runs and not by the compiler?
    fn is_runtime(&self, e: &Expr) -> bool {
        match e {
            Expr::Name(n) if self.locals.contains_key(&n.name) => false,
            Expr::Name(n) => {
                self.slots.contains_key(&n.name)
                    || matches!(
                        self.decls.get(n.name.as_str()).map(|d| &d.kind),
                        Some(DeclKind::Static(s)) if s.ty.len.is_none()
                    )
            }
            Expr::Unary { op, operand, .. } => *op == UnOp::Deref || self.is_runtime(operand),
            Expr::Call { .. } => true,
            // a cast to a pointer of a sized type is computed at runtime even
            // from a constant, so `+` on it scales (see `ptr_kind`)
            Expr::Cast { expr, ty, .. } => {
                self.is_runtime(expr)
                    || Self::cast_pointee(ty).is_some_and(|p| p != "opaque" && p != "u8")
            }
            Expr::Field { .. } if self.size_target(e).is_some() => false,
            Expr::Field { base, .. } => {
                self.is_local_field_read(e)
                    || matches!(**base, Expr::Cast { .. })
                    || self.is_static_place(e)
                    || (matches!(**base, Expr::Index { .. } | Expr::Field { .. }) && self.is_runtime(base))
            }
            // `T[i]` with a runtime index reads memory
            Expr::Index { base, index, .. } => {
                self.is_runtime(index)
                    || self.ptr_place_pointee(base).is_some()
                    || self.is_static_place(e)
                    || (matches!(**base, Expr::Index { .. } | Expr::Field { .. }) && self.is_runtime(base))
            }
            // a union literal with a runtime field value is packed at runtime
            Expr::Literal { ty, fields, .. } => {
                matches!(self.decls.get(ty.name.as_str()).map(|d| &d.kind), Some(DeclKind::Union(_)))
                    && fields.iter().any(|f| self.is_runtime(&f.value))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.is_runtime(lhs) || self.is_runtime(rhs) || self.promotes(*op, lhs, rhs)
            }
            _ => false,
        }
    }

    /// is `e` a field or element chain rooted at a static (`G.a`, `B[1]`,
    /// `G.in.b`, `B[1].x`)? Such a read loads from memory, with constant
    /// indices too. Names of types and consts (`S.size`) are not places.
    fn is_static_place(&self, e: &Expr) -> bool {
        match e {
            Expr::Name(n) => {
                !self.locals.contains_key(&n.name)
                    && matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Static(_)))
            }
            Expr::Field { base, .. } | Expr::Index { base, .. } => self.is_static_place(base),
            _ => false,
        }
    }

    /// is `name` the builtin `null`: a compile-time 0, a `ptr opaque`? A
    /// declaration, local or parameter of that name takes precedence.
    fn is_null(&self, name: &str) -> bool {
        name == NULL
            && !self.decls.contains_key(name)
            && !self.locals.contains_key(name)
            && !self.slots.contains_key(name)
    }

    /// is `e` a link-time address (`@x`, `IMAGE_END!`, `@x + 4`, a const holding one)?
    fn is_addr(&self, e: &Expr, depth: u32) -> bool {
        if depth > 16 {
            return false;
        }
        match e {
            Expr::AddrOf { .. } => true,
            Expr::Macro(m) => {
                section_label(&m.name.name).is_some() && !self.decls.contains_key(m.name.name.as_str())
            }
            Expr::Name(n) if !self.locals.contains_key(&n.name) => {
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Const(c)) => self.is_addr(&c.value, depth + 1),
                    _ => false,
                }
            }
            Expr::Binary { op, lhs, rhs, .. } if matches!(op, BinOp::Add | BinOp::Sub) => {
                self.is_addr(lhs, depth + 1) != self.is_addr(rhs, depth + 1)
                    && (*op == BinOp::Add || self.is_addr(lhs, depth + 1))
            }
            _ => false,
        }
    }

    /// is `e` a `const { }` that mentions an address, so it is not an int?
    fn is_link_block(&self, e: &Expr) -> bool {
        fn mentions(c: &Compiler, e: &Expr, depth: u32) -> bool {
            if depth > 16 {
                return false;
            }
            match e {
                Expr::AddrOf { .. } => true,
                Expr::Macro(m) => {
                    section_label(&m.name.name).is_some() && !c.decls.contains_key(m.name.name.as_str())
                }
                Expr::Name(n) if !c.locals.contains_key(&n.name) => {
                    match c.decls.get(n.name.as_str()).map(|d| &d.kind) {
                        Some(DeclKind::Const(k)) => mentions(c, &k.value, depth + 1),
                        _ => false,
                    }
                }
                Expr::Unary { operand, .. } => mentions(c, operand, depth + 1),
                Expr::Binary { lhs, rhs, .. } => {
                    mentions(c, lhs, depth + 1) || mentions(c, rhs, depth + 1)
                }
                Expr::ConstBlock { expr, .. } => mentions(c, expr, depth + 1),
                _ => false,
            }
        }
        fn link_block(c: &Compiler, e: &Expr, depth: u32) -> bool {
            match e {
                Expr::ConstBlock { .. } => mentions(c, e, 0),
                Expr::Name(n) if depth < 16 && !c.locals.contains_key(&n.name) => {
                    match c.decls.get(n.name.as_str()).map(|d| &d.kind) {
                        Some(DeclKind::Const(k)) => link_block(c, &k.value, depth + 1),
                        _ => false,
                    }
                }
                _ => false,
            }
        }
        link_block(self, e, 0)
    }

    /// does `l OP r` involve a link-time address in a way the compiler cannot
    /// fold (anything but `addr +/- int`)? Then it is computed at runtime.
    fn promotes(&self, op: BinOp, l: &Expr, r: &Expr) -> bool {
        // a `const { }` with an address in it is a link-time value: operators
        // on it outside the block are computed at runtime
        if self.is_link_block(l) || self.is_link_block(r) {
            return true;
        }
        let (la, ra) = (self.is_addr(l, 0), self.is_addr(r, 0));
        if !la && !ra {
            return false;
        }
        match op {
            BinOp::Add => la && ra,
            BinOp::Sub => ra,
            _ => true,
        }
    }

    /// is `e` a pointer, and to what? An array's name or a `@x` is a pointer
    /// to bytes (`Ptr(None)`), as is a `ptr` of an opaque pointee.
    fn ptr_kind(&self, e: &Expr) -> PtrKind {
        match e {
            Expr::Binary { op, lhs, rhs, .. } if matches!(op, BinOp::Add | BinOp::Sub) => {
                match (self.ptr_kind(lhs), self.ptr_kind(rhs)) {
                    (PtrKind::Ptr(p), PtrKind::Int) => PtrKind::Ptr(p),
                    (PtrKind::Int, PtrKind::Ptr(p)) if *op == BinOp::Add => PtrKind::Ptr(p),
                    _ => PtrKind::Int,
                }
            }
            Expr::Name(n) if self.is_null(&n.name) => PtrKind::Ptr(None),
            Expr::Name(n) if self.locals.contains_key(&n.name) => PtrKind::Int,
            Expr::Name(n) if self.slots.contains_key(&n.name) => match self.ptrs.get(&n.name) {
                Some(p) => PtrKind::Ptr(Some(p.clone())),
                None => PtrKind::Int,
            },
            Expr::Name(n) => match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                Some(DeclKind::Static(s)) if s.ty.len.is_some() => PtrKind::Ptr(None),
                Some(DeclKind::Static(s)) if s.ty.pointee.is_some() => {
                    PtrKind::Ptr(self.pointee_of(e))
                }
                _ => PtrKind::Int,
            },
            Expr::AddrOf { .. } => PtrKind::Ptr(None),
            Expr::Cast { ty, .. } => match Self::cast_pointee(ty) {
                Some(p) => PtrKind::Ptr(Some(p)),
                None => PtrKind::Int,
            },
            Expr::Index { .. } | Expr::Field { .. } => match self.pointee_of(e) {
                Some(p) => PtrKind::Ptr(Some(p)),
                None => PtrKind::Int,
            },
            _ => PtrKind::Int,
        }
    }

    /// the element type of `e` if it names an array static
    fn array_elem(&self, e: &Expr) -> Option<String> {
        let Expr::Name(n) = e else { return None };
        if self.locals.contains_key(&n.name) || self.slots.contains_key(&n.name) {
            return None;
        }
        match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
            Some(DeclKind::Static(s)) if s.ty.len.is_some() && s.ty.pointee.is_none() => {
                Some(s.ty.name.name.clone())
            }
            _ => None,
        }
    }

    /// bytes of one `T`, or `None` if it is not known (`opaque`)
    fn pointee_size(&mut self, ty: &str, span: &Span) -> Res<Option<u32>> {
        if ty == "opaque" {
            return Ok(None);
        }
        let id = Ident {
            name: ty.to_string(),
            span: span.clone(),
        };
        Ok(Some(self.type_size_align(&id)?.0))
    }

    /// multiply `$d0` by the element size of `ty`: the ISA has no multiply, so
    /// only a power of two works, as one `shlimm`
    fn scale_d0(&mut self, ty: &str, span: &Span, out: &mut Vec<String>) -> Res<()> {
        let Some(size) = self.pointee_size(ty, span)? else {
            return Ok(());
        };
        if size > 1 && !size.is_power_of_two() {
            // shift-and-add (Horner) over the set bits of the size, x kept in `$d1`
            out.push("mov32 $d1, $d0".into());
            let mut prev = 31 - size.leading_zeros();
            for k in (0..prev).rev().filter(|k| size >> k & 1 == 1) {
                out.push(format!("shlimm $d0, {}", prev - k));
                out.push("add32 $d0, $d1".into());
                prev = k;
            }
            if prev > 0 {
                out.push(format!("shlimm $d0, {prev}"));
            }
        } else if size > 1 {
            out.push(format!("shlimm $d0, {}", size.trailing_zeros()));
        }
        Ok(())
    }

    /// a compile-time int, if `e` is one
    fn const_int(&mut self, e: &Expr) -> Option<i128> {
        if self.is_runtime(e) {
            return None;
        }
        let scope = self.locals.clone();
        match self.eval(e, &scope) {
            Ok(Value::Int(i)) => Some(i),
            _ => None,
        }
    }

    /// does computing `e` clobber `$d2` (a nested operation, a call, a union
    /// literal), so a value waiting in `$d2` would be lost?
    fn clobbers_d2(&self, e: &Expr) -> bool {
        if !self.is_runtime(e) {
            return false;
        }
        match e {
            Expr::Call { .. } | Expr::Binary { .. } | Expr::Literal { .. } => true,
            Expr::Unary { operand, .. } => self.clobbers_d2(operand),
            Expr::Cast { expr, .. } => self.clobbers_d2(expr),
            Expr::Index { base, index, .. } => self.clobbers_d2(base) || self.clobbers_d2(index),
            Expr::Field { base, .. } => self.clobbers_d2(base),
            Expr::Ref { place, .. } => self.clobbers_d2(place),
            _ => false,
        }
    }

    /// load `lhs` and `rhs` (each scaled by the element size of its pointee,
    /// if given) as the left in `$d2` and the right in `$d0`. When the right
    /// operand clobbers `$d2` the left waits on the stack while it is computed.
    fn load_lr(
        &mut self,
        lhs: &'a Expr,
        rhs: &'a Expr,
        scale_l: Option<String>,
        scale_r: Option<String>,
        span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        self.load_operand(lhs, out)?;
        if let Some(t) = scale_l {
            self.scale_d0(&t, span, out)?;
        }
        let spill = self.clobbers_d2(rhs);
        if spill {
            self.push_d0(out);
        } else {
            out.push("mov32 $d2, $d0".into());
        }
        self.load_operand(rhs, out)?;
        if let Some(t) = scale_r {
            self.scale_d0(&t, span, out)?;
        }
        if spill {
            out.push("load32 $d2, $sp".into());
            out.push("add $sp, 4".into());
            self.pushed -= 1;
        }
        Ok(())
    }

    /// `a & b`, `a | b`, `a ^ b`, `a << b`, `a >> b` and `a * 2^k`, `a / 2^k`,
    /// `a % 2^k` of runtime values, left in `$d0`. A compile-time right side
    /// uses the immediate form. Unsigned: `>>` and `/` are logical shifts.
    fn runtime_bitop(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let Expr::Binary { op, lhs, rhs, span } = e else {
            unreachable!()
        };
        let (mut lhs, mut rhs) = (lhs, rhs);
        // `2^k * x` is `x * 2^k`
        if *op == BinOp::Mul && self.const_int(lhs).is_some() && self.const_int(rhs).is_none() {
            std::mem::swap(&mut lhs, &mut rhs);
        }
        let k = self.const_int(rhs);
        let pow2 = |k: Option<i128>| k.filter(|n| *n > 0 && (*n as u128).is_power_of_two());
        // the immediate form, and its operand
        let (imm, amount): (&str, i128) = match (op, k) {
            (BinOp::BitAnd, Some(n)) => ("andimm32", n),
            (BinOp::BitOr, Some(n)) => ("orimm32", n),
            (BinOp::BitXor, Some(n)) => ("xorimm32", n),
            (BinOp::Shl | BinOp::Shr, Some(n)) if !(0..32).contains(&n) => {
                return self.fail(
                    rhs.span(),
                    format!("a shift by {n} is out of range, the amount is 0 to 31"),
                );
            }
            (BinOp::Shl, Some(n)) => ("shlimm", n),
            (BinOp::Shr, Some(n)) => ("shrimm", n),
            (BinOp::Mul, n) if pow2(n).is_some() => ("shlimm", pow2(n).unwrap().trailing_zeros() as i128),
            (BinOp::Div, n) if pow2(n).is_some() => ("shrimm", pow2(n).unwrap().trailing_zeros() as i128),
            (BinOp::Rem, n) if pow2(n).is_some() => ("andimm32", pow2(n).unwrap() - 1),
            (BinOp::Mul | BinOp::Div | BinOp::Rem, _) => {
                let sym = match op {
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    _ => "%",
                };
                let why = match k {
                    Some(n) => format!("{n} is not a power of two"),
                    None => "the right side is a runtime value, not a compile-time constant".to_string(),
                };
                return self.fail(
                    span,
                    format!(
                        "a runtime `{sym}` needs a right side that is a compile-time power of two, but {why} (the ISA has no multiply or divide; shift and add by hand)"
                    ),
                );
            }
            _ => ("", 0),
        };
        if !imm.is_empty() {
            self.load_operand(lhs, out)?;
            if !(-(1i128 << 31)..=u32::MAX as i128).contains(&amount) {
                return self.fail(rhs.span(), format!("value {amount} does not fit in 32 bits"));
            }
            out.push(format!("{imm} $d0, {amount}"));
            return Ok(());
        }
        let ins = match op {
            BinOp::BitAnd => "and32",
            BinOp::BitOr => "or32",
            BinOp::BitXor => "xor32",
            BinOp::Shl => "shl32",
            _ => "shr32",
        };
        self.load_lr(lhs, rhs, None, None, span, out)?;
        out.push(format!("{ins} $d2, $d0"));
        out.push("mov32 $d0, $d2".into());
        Ok(())
    }

    /// `a + b` or `a - b` of runtime values, left in `$d0`. The left goes in
    /// `$d2` while the right is loaded, so the right cannot itself be an
    /// operation (only the left may nest). `ptr T +/- int` counts in whole
    /// `T`s; `ptr - ptr` is bytes if either is an address constant or has an
    /// unknown pointee, and whole `T`s of the same `T` when `T` is a power of
    /// two wide (a `shrimm`; the ISA has no divide).
    fn runtime_binary(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let Expr::Binary { op, lhs, rhs, span } = e else {
            unreachable!()
        };
        if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            return self.runtime_compare(*op, lhs, rhs, out);
        }
        if matches!(op, BinOp::And | BinOp::Or) {
            return self.runtime_logic(*op, lhs, rhs, out);
        }
        if !matches!(op, BinOp::Add | BinOp::Sub) {
            return self.runtime_bitop(e, out);
        }
        let (lk, rk) = (self.ptr_kind(lhs), self.ptr_kind(rhs));
        let (mut scale_l, mut scale_r) = (None, None);
        let mut shift_after = None;
        match (&lk, &rk, op) {
            (PtrKind::Int, PtrKind::Int, _) => {}
            (PtrKind::Ptr(a), PtrKind::Ptr(b), BinOp::Sub) => {
                // an array's name knows its element type: the difference is
                // always in elements; only two untyped pointers (`@x`, `ptr
                // opaque`) count bytes
                let known = |t: &Option<String>| t.clone().filter(|t| t != "opaque");
                let a = known(a).or_else(|| self.array_elem(lhs));
                let b = known(b).or_else(|| self.array_elem(rhs));
                if let (Some(a), Some(b)) = (&a, &b) {
                    if a != b {
                        return self.fail(
                            span,
                            format!("cannot subtract `ptr {b}` from `ptr {a}`: the pointers are to different types"),
                        );
                    }
                }
                // the element type, if either side has one
                if let Some(t) = a.as_ref().or(b.as_ref()) {
                    match self.pointee_size(t, span)? {
                        Some(n) if n > 1 && !n.is_power_of_two() => {
                            return self.fail(
                                span,
                                format!("the element count of `ptr {t}` needs a divide by {n}, but the ISA has no divide; only a power of two works, or cast both pointers to `ptr u8` to get bytes"),
                            );
                        }
                        Some(n) if n > 1 => shift_after = Some(n.trailing_zeros()),
                        _ => {}
                    }
                }
            }
            (PtrKind::Ptr(_), PtrKind::Ptr(_), _) => {
                return self.fail(span, "two pointers cannot be added");
            }
            (PtrKind::Ptr(p), PtrKind::Int, _) => scale_r = p.clone(),
            (PtrKind::Int, PtrKind::Ptr(p), BinOp::Add) => scale_l = p.clone(),
            (PtrKind::Int, PtrKind::Ptr(_), _) => {
                return self.fail(span, "a pointer cannot be subtracted from an int");
            }
        }
        self.load_lr(lhs, rhs, scale_l, scale_r, span, out)?;
        out.push(
            if *op == BinOp::Add {
                "add32 $d2, $d0"
            } else {
                "sub32 $d2, $d0"
            }
            .into(),
        );
        if let Some(k) = shift_after {
            out.push(format!("shrimm $d2, {k}"));
        }
        out.push("mov32 $d0, $d2".into());
        Ok(())
    }

    /// after a compare, set `$d0` to 1 if the cond flag is set (to 0 if
    /// `inverse`, where the flag means the opposite). `movimm32` leaves the
    /// flag alone, so: preset, `cjump` over the other value.
    fn flag_to_d0(&mut self, inverse: bool, out: &mut Vec<String>) -> Res<()> {
        self.labels += 1;
        let end = format!(".cmp{}", self.labels);
        out.push(format!("movimm32 $d0, {}", !inverse as u32));
        out.push(format!("cjump {end}"));
        out.push(format!("movimm32 $d0, {}", inverse as u32));
        out.push(format!("{end}:"));
        Ok(())
    }

    /// load `e` as a 0/1 in `$d0`: a runtime comparison, `&&`, `||` or `!` is
    /// already one, anything else is "is it not zero"
    fn load_bool(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        self.load_value(e, out)?;
        let is_bool = self.is_runtime(e)
            && match e {
                Expr::Binary { op, .. } => matches!(
                    op,
                    BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::And
                        | BinOp::Or
                ),
                Expr::Unary { op, .. } => *op == UnOp::Not,
                _ => false,
            };
        if !is_bool {
            out.push("nz $d0".into());
            self.flag_to_d0(false, out)?;
        }
        Ok(())
    }

    /// runtime `a && b` / `a || b` as 0 or 1 in `$d0`, short-circuit: when `a`
    /// decides the result, `$d0` already holds it (0 for `&&`, 1 for `||`)
    fn runtime_logic(
        &mut self,
        op: BinOp,
        lhs: &'a Expr,
        rhs: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<()> {
        self.load_bool(lhs, out)?;
        self.labels += 1;
        let end = format!(".logic{}", self.labels);
        out.push(if op == BinOp::And { "z $d0" } else { "nz $d0" }.into());
        out.push(format!("cjump {end}"));
        self.load_bool(rhs, out)?;
        out.push(format!("{end}:"));
        Ok(())
    }

    /// `a OP b` for a comparison of runtime values as 0 or 1 in `$d0`
    fn runtime_compare(
        &mut self,
        op: BinOp,
        lhs: &'a Expr,
        rhs: &'a Expr,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let inverse = self.compare_flag(op, lhs, rhs, false, out)?;
        self.flag_to_d0(inverse, out)
    }

    /// is `e` a compile-time int or address that can be an immediate?
    fn const_imm(&mut self, e: &Expr) -> Res<Option<String>> {
        if self.is_runtime(e) {
            return Ok(None);
        }
        let scope = self.locals.clone();
        match self.eval(e, &scope)? {
            Value::Int(_) | Value::Addr(..) | Value::Link(_) => Ok(Some(self.mem_const(e)?)),
            _ => Ok(None),
        }
    }

    /// compare `lhs OP rhs` and leave the answer in the cond flag. All
    /// comparisons are UNSIGNED, like the ISA's `lt32`/`le32`. Returns whether
    /// the flag holds the NEGATION of the comparison. With `want_inverse` the
    /// negation is used when the ISA has it in one instruction (so a branch
    /// that skips when the comparison is false is one `cjump`); the immediate
    /// forms only have `<`, `<=`, `==` and `!=`, so `<`/`<=` against a constant
    /// cannot be negated and `>`/`>=` cannot be direct.
    /// Registers: a constant right operand is an immediate with the left in
    /// `$d0`; otherwise the left is in `$d2` and the right in `$d0`. A right
    /// operand that is an operation or call (it clobbers `$d2`) is lifted by
    /// pushing the left onto the stack around it.
    fn compare_flag(
        &mut self,
        op: BinOp,
        lhs: &'a Expr,
        rhs: &'a Expr,
        want_inverse: bool,
        out: &mut Vec<String>,
    ) -> Res<bool> {
        let (mut op, mut l, mut r) = (op, lhs, rhs);
        if self.const_imm(l)?.is_some() && self.const_imm(r)?.is_none() {
            // `c < x` is `x > c`
            (l, r) = (r, l);
            op = match op {
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                o => o,
            };
        }
        if let Some(imm) = self.const_imm(r)? {
            self.load_operand(l, out)?;
            // (direct, inverse) instruction names
            let (d, i) = match op {
                BinOp::Lt => (Some("ltimm32"), None),
                BinOp::Le => (Some("leimm32"), None),
                BinOp::Gt => (None, Some("leimm32")),
                BinOp::Ge => (None, Some("ltimm32")),
                BinOp::Eq => (Some("eqimm32"), Some("neimm32")),
                _ => (Some("neimm32"), Some("eqimm32")),
            };
            let (name, inverse) = match (d, i) {
                (Some(d), Some(i)) => (if want_inverse { i } else { d }, want_inverse),
                (Some(d), None) => (d, false),
                (None, Some(i)) => (i, true),
                _ => unreachable!(),
            };
            out.push(format!("{name} $d0, {imm}"));
            return Ok(inverse);
        }
        self.load_operand(l, out)?;
        if matches!(r, Expr::Binary { .. } | Expr::Call { .. } | Expr::Unary { .. }) || self.clobbers_d2(r) {
            self.push_d0(out);
            self.load_operand(r, out)?;
            out.push("load32 $d2, $sp".into());
            out.push("add $sp, 4".into());
            self.pushed -= 1;
        } else {
            out.push("mov32 $d2, $d0".into());
            self.load_operand(r, out)?;
        }
        // a in $d2, b in $d0; `>`/`>=` swap into `<`/`<=`
        let (x, y, op) = match op {
            BinOp::Gt => ("$d0", "$d2", BinOp::Lt),
            BinOp::Ge => ("$d0", "$d2", BinOp::Le),
            o => ("$d2", "$d0", o),
        };
        let (inst, inverse) = match (op, want_inverse) {
            (BinOp::Lt, false) => (format!("lt32 {x}, {y}"), false),
            (BinOp::Lt, true) => (format!("le32 {y}, {x}"), true),
            (BinOp::Le, false) => (format!("le32 {x}, {y}"), false),
            (BinOp::Le, true) => (format!("lt32 {y}, {x}"), true),
            (BinOp::Eq, false) => (format!("eq32 {x}, {y}"), false),
            (BinOp::Eq, true) => (format!("ne32 {x}, {y}"), true),
            (_, false) => (format!("ne32 {x}, {y}"), false),
            (_, true) => (format!("eq32 {x}, {y}"), true),
        };
        out.push(inst);
        Ok(inverse)
    }

    /// `load_value`, except an array's name is its address, not its first word
    fn load_operand(&mut self, e: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        if let Expr::Name(n) = e
            && !self.locals.contains_key(&n.name)
            && !self.slots.contains_key(&n.name)
            && matches!(
                self.decls.get(n.name.as_str()).map(|d| &d.kind),
                Some(DeclKind::Static(s)) if s.ty.len.is_some()
            )
        {
            out.push(format!("movimm32 $d0, {}", n.name));
            return Ok(());
        }
        self.load_value(e, out)
    }

    /// a source-map marker for the code that follows, attributed to `span`'s line
    fn mark(&mut self, span: &Span, out: &mut Vec<String>) {
        out.push(format!("{MARK}{}:", self.marks.len()));
        self.marks.push((
            span.source.id.clone(),
            span.start.line,
            self.cur_fn_name.clone(),
        ));
    }

    fn fn_stmt(&mut self, s: &'a Stmt, out: &mut Vec<String>) -> Res<()> {
        if self.map {
            let span = match s {
                Stmt::Block(_) | Stmt::ConstIf(_) => None,
                Stmt::Macro(m) => Some(&m.span),
                Stmt::Asm(b) => Some(&b.span),
                Stmt::If(i) => Some(&i.span),
                Stmt::Loop { span, .. }
                | Stmt::ForRange { span, .. }
                | Stmt::Return { span, .. }
                | Stmt::Match { span, .. }
                | Stmt::Assign { span, .. }
                | Stmt::Let { span, .. }
                | Stmt::OpAssign { span, .. }
                | Stmt::While { span, .. }
                | Stmt::Continue(span)
                | Stmt::Break(span) => Some(span),
                Stmt::Expr(e) => Some(e.span()),
            };
            if let Some(span) = span {
                self.mark(span, out);
            }
        }
        self.fn_stmt_inner(s, out)
    }

    fn fn_stmt_inner(&mut self, s: &'a Stmt, out: &mut Vec<String>) -> Res<()> {
        if let Stmt::Assign { target, value, .. } = s {
            self.check_ptr_assign(target, value);
            if let Some(sig) = self.sig_of(target) {
                self.check_fn_value(&sig, value);
            }
        }
        match s {
            Stmt::Block(b) => self.fn_block(b, out),
            Stmt::If(i) => self.fn_if(i, out),
            Stmt::ConstIf(i) => {
                let scope = self.locals.clone();
                match self.select(i, &scope)? {
                    Some(b) => self.fn_block(b, out),
                    None => Ok(()),
                }
            }
            Stmt::Asm(b) => {
                let scope = self.locals.clone();
                self.asm_block(b, &scope, out)
            }
            Stmt::Macro(m) => {
                let scope = self.locals.clone();
                self.call(&m.name, &m.args, &m.span, &scope, out)
            }
            Stmt::Loop { body, .. } => {
                self.labels += 1;
                let top = format!(".loop{}", self.labels);
                let end = format!("{top}.end");
                out.push(format!("{top}:"));
                self.loops.push(end.clone());
                self.conts.push(top.clone());
                let r = self.fn_block(body, out);
                self.conts.pop();
                self.loops.pop();
                out.push(format!("jump {top}"));
                out.push(format!("{end}:"));
                r
            }
            Stmt::While { cond, body, .. } => self.while_stmt(cond, body, out),
            Stmt::Break(span) => match self.loops.last() {
                Some(end) => {
                    out.push(format!("jump {end}"));
                    Ok(())
                }
                None => self.fail(
                    span,
                    "`break` is only valid inside a `loop`, `while` or `for`",
                ),
            },
            Stmt::Continue(span) => match self.conts.last() {
                Some(next) => {
                    out.push(format!("jump {next}"));
                    Ok(())
                }
                None => self.fail(
                    span,
                    "`continue` is only valid inside a `loop`, `while` or `for`",
                ),
            },
            Stmt::Return { value, span } => self.return_stmt(value.as_ref(), span, out),
            Stmt::Match {
                scrutinee,
                arms,
                span,
            } => self.fn_match(scrutinee, arms, span, out),
            Stmt::Let { name, ty, value, .. } => self.let_stmt(name, ty.as_ref(), value, out),
            Stmt::ForRange {
                var,
                start,
                cond,
                body,
                konst: true,
                ..
            } => self.unroll(var, start, cond, body, out),
            Stmt::ForRange {
                var,
                start,
                cond,
                body,
                konst: false,
                ..
            } => self.for_range(var, start, cond, body, out),
            Stmt::OpAssign { op, target, value, .. } if self.local_field_root(target).is_some() => {
                self.assign_local_field(Some(*op), target, value, out)
            }
            Stmt::OpAssign {
                op,
                target:
                    Expr::Unary {
                        op: UnOp::Deref,
                        operand,
                        ..
                    },
                value,
                ..
            } => self.deref_op_assign(*op, operand, value, out),
            Stmt::OpAssign { op, target, value, .. } => self.op_assign(*op, target, value, out),
            Stmt::Assign {
                target,
                value: Expr::Literal { ty, fields, .. },
                ..
            } if self.is_struct(&ty.name) => self.assign_literal(target, ty, fields, out),
            Stmt::Assign { target, value, .. } if self.agg_ty(target).is_some() => {
                self.assign_agg(target, value, out)
            }
            Stmt::Assign {
                target:
                    Expr::Unary {
                        op: UnOp::Deref,
                        operand,
                        ..
                    },
                value,
                ..
            } => {
                // `deref ptr = value`: the pointer is kept in `$d2` while the value loads
                let bits = self.deref_bits(operand)?;
                if bits < 32 {
                    self.check_fits(value, bits)?;
                }
                self.load_value(operand, out)?;
                if self.clobbers_d2(value) {
                    // a call or operation clobbers `$d2`, so the pointer waits on the stack
                    self.push_d0(out);
                    self.load_value(value, out)?;
                    out.push("mov32 $d1, $sp".into());
                    out.push("load32 $d2, $d1".into());
                    out.push("add $sp, 4".into());
                    self.pushed -= 1;
                } else {
                    out.push("mov32 $d2, $d0".into());
                    self.load_value(value, out)?;
                }
                out.push(format!("{} $d2, $d0", store_inst(bits)));
                Ok(())
            }
            Stmt::Assign {
                target,
                value,
                ..
            } if self.local_slot(target).is_some() => {
                let slot = self.local_slot(target).unwrap();
                self.load_value(value, out)?;
                self.slot_addr(slot, out);
                out.push("store32 $d1, $d0".into());
                Ok(())
            }
            Stmt::Assign { target, value, .. } if self.local_field_root(target).is_some() => {
                self.assign_local_field(None, target, value, out)
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => self.assign(target, value, span, out),
            Stmt::Expr(Expr::Call { callee, span, .. })
                if matches!(&**callee, Expr::Name(n)
                    if matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Asm(_)))) =>
            {
                let Expr::Name(n) = &**callee else {
                    unreachable!()
                };
                self.fail(
                    span,
                    format!("`{0}` is an asm function, invoke it as `{0}!`", n.name),
                )
            }
            Stmt::Expr(Expr::Call { callee, args, span }) if self.is_indirect(callee) => {
                // through a fn pointer; a result in `$d0` is discarded
                self.indirect_call(callee, args, span, true, out)
            }
            Stmt::Expr(Expr::Call { callee, args, span })
                if matches!(&**callee, Expr::Name(n)
                    if !self.slots.contains_key(&n.name) && matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Fn(f)) if f.nude.is_none() && f.thin.is_none())) =>
            {
                // the result in `$d0`, if any, is discarded
                self.call_stmt(callee, args, span, out)
            }
            Stmt::Expr(Expr::Call { callee, args, span })
                if matches!(&**callee, Expr::Name(n)
                    if matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Fn(f)) if f.nude.is_none())) =>
            {
                let Expr::Name(n) = &**callee else {
                    unreachable!()
                };
                self.call(n, args, span, &Scope::new(), out)
            }
            Stmt::Expr(Expr::Call { callee, span, .. })
                if matches!(&**callee, Expr::Name(n)
                    if matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind), Some(DeclKind::Fn(f)) if f.nude.is_some())) =>
            {
                let Expr::Name(n) = &**callee else {
                    unreachable!()
                };
                self.fail_note(
                    span,
                    format!("nude fn `{}` cannot be called", n.name),
                    "a nude fn has no frame and no calling convention, it is an entry point or handler; make it a plain or `thin` fn to call it",
                )
            }
            Stmt::Expr(Expr::Call { callee, span, .. }) if !matches!(&**callee, Expr::Name(_)) => {
                self.fail_note(
                    span,
                    "this cannot be called, it is not a fn pointer",
                    "call a fn by name, or a value of a `fn(..)` type: a parameter, a static, an element of a static array, or a `let` holding one",
                )
            }
            Stmt::Expr(Expr::Call { callee, args, span }) => {
                let Expr::Name(n) = &**callee else {
                    unreachable!()
                };
                self.call(n, args, span, &Scope::new(), out)
            }
            Stmt::Expr(e) => self.fail_note(
                &e.span().clone(),
                "this expression is not a statement",
                "a statement is a call (`f()`, `m!`), an assignment, `let`, `return` or a control-flow statement",
            ),
        }
    }

    /// emit the test of an `if`/`while` condition, jumping to `els` when it is
    /// false. `base` names the labels the test may need. Returns whether the
    /// condition compiled; a type test fails outright.
    fn jump_unless(
        &mut self,
        cond: &'a Expr,
        els: &str,
        base: &str,
        out: &mut Vec<String>,
    ) -> Res<Option<bool>> {
        if let Expr::TypeTest { span, .. } = cond {
            let span = span.clone();
            return self.fail(
                &span,
                "a type test is decided at compile time, use `const if`",
            );
        }
        let ok;
        match cond {
            // a comparison branches straight off the cond flag
            Expr::Binary { op, lhs, rhs, .. }
                if self.is_runtime(cond)
                    && matches!(
                        op,
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    ) =>
            {
                match self.compare_flag(*op, lhs, rhs, true, out) {
                    Ok(true) => out.push(format!("cjump {els}")),
                    Ok(false) => {
                        // the flag is the condition itself: skip the jump over
                        out.push(format!("cjump {base}.then"));
                        out.push(format!("jump {els}"));
                        out.push(format!("{base}.then:"));
                    }
                    Err(_) => {}
                }
                ok = true;
            }
            _ => {
                ok = self.load_value(cond, out).is_ok();
                out.push("eqimm32 $d0, 0".into());
                out.push(format!("cjump {els}"));
            }
        }
        Ok(Some(ok))
    }

    /// `while cond { body }`: the test runs before every pass; `continue`
    /// jumps back to it
    fn while_stmt(&mut self, cond: &'a Expr, body: &'a Block, out: &mut Vec<String>) -> Res<()> {
        self.labels += 1;
        let top = format!(".while{}", self.labels);
        let end = format!("{top}.end");
        out.push(format!("{top}:"));
        let mut ok = self.jump_unless(cond, &end, &top, out)?.unwrap_or(false);
        self.loops.push(end.clone());
        self.conts.push(top.clone());
        ok &= self.fn_block(body, out).is_ok();
        self.conts.pop();
        self.loops.pop();
        out.push(format!("jump {top}"));
        out.push(format!("{end}:"));
        ok.then_some(()).ok_or(Abort)
    }

    /// `if cond { ... } else ...`: the condition is loaded into `$d0` (see
    /// `load_value`) and the `then` block runs when it is not zero. A runtime
    /// comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`) instead sets the cond flag
    /// and jumps on it, with no 0/1 value. Comparisons are unsigned.
    fn fn_if(&mut self, i: &'a If<Block>, out: &mut Vec<String>) -> Res<()> {
        self.labels += 1;
        let base = format!(".if{}", self.labels);
        let els = format!("{base}.else");
        let end = format!("{base}.end");
        let Some(mut ok) = self.jump_unless(&i.cond, &els, &base, out)? else {
            unreachable!()
        };
        ok &= self.fn_block(&i.then, out).is_ok();
        if i.otherwise.is_some() {
            out.push(format!("jump {end}"));
        }
        out.push(format!("{els}:"));
        match &i.otherwise {
            Some(Else::If(n)) => {
                // an `else if` condition maps to its own line
                if self.map {
                    self.mark(&n.span, out);
                }
                ok &= self.fn_if(n, out).is_ok()
            }
            Some(Else::Block(b)) => ok &= self.fn_block(b, out).is_ok(),
            None => {}
        }
        if i.otherwise.is_some() {
            out.push(format!("{end}:"));
        }
        ok.then_some(()).ok_or(Abort)
    }

    /// `match value { 0 => arm  1..4 => arm  1 => arm  _ => arm }`: the block's
    /// `$d0` is compared with each pattern in turn (all tests run before any
    /// arm, so `$d0` is intact) and control jumps to the first arm that
    /// matches, or to `_`. Arms end by jumping past the match.
    fn fn_match(
        &mut self,
        scrutinee: &'a Expr,
        arms: &'a [MatchArm],
        span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let mut ok = true;
        // the labels are numbered before the arms, which may nest matches
        self.labels += 1;
        let base = format!(".match{}", self.labels);
        let scope = self.locals.clone();

        if arms.is_empty() {
            return self.fail(span, "empty `match`; it needs at least a `_ =>` arm");
        }

        // patterns: constants, no duplicates, `_` last and present
        let mut seen: HashMap<i128, &Span> = HashMap::new();
        // per arm: None for `_`, else the (lo, hi) bounds, `hi` inclusive
        // (a plain value has lo == hi)
        let mut values: Vec<Option<(i128, i128)>> = Vec::new();
        let mut default = None;
        for (i, arm) in arms.iter().enumerate() {
            match &arm.pattern {
                MatchPattern::Default(sp) => {
                    if default.is_some() {
                        ok = false;
                        self.fail::<()>(sp, "duplicate `_` arm").ok();
                    } else if i + 1 != arms.len() {
                        ok = false;
                        self.fail::<()>(sp, "`_` must be the last arm of a `match`").ok();
                    }
                    default.get_or_insert(i);
                    values.push(None);
                }
                MatchPattern::Value(e) => {
                    let v = self.pattern_int(e, &scope, &mut ok);
                    if let Some(n) = v {
                        if seen.insert(n, e.span()).is_some() {
                            ok = false;
                            self.fail::<()>(e.span(), format!("duplicate pattern {n}")).ok();
                        }
                    }
                    values.push(v.map(|n| (n, n)));
                }
                MatchPattern::Range { lo, hi, inclusive, span } => {
                    let l = self.pattern_int(lo, &scope, &mut ok);
                    let h = self.pattern_int(hi, &scope, &mut ok);
                    let mut bounds = None;
                    if let (Some(l), Some(h)) = (l, h) {
                        let top = if *inclusive { h } else { h - 1 };
                        if top < l {
                            ok = false;
                            self.fail::<()>(span, "empty range pattern; the start must be below the end")
                                .ok();
                        } else {
                            bounds = Some((l, top));
                        }
                    }
                    values.push(bounds);
                }
            }
        }
        if default.is_none() {
            ok = false;
            self.fail::<()>(span, "match needs a `_ =>` arm").ok();
        }
        if !ok {
            // still compile the arms so their own errors are reported
            for arm in arms {
                let _ = self.fn_block(&arm.body, &mut Vec::new());
            }
            return Err(Abort);
        }

        // the scrutinee ends up in `$d0`, which the tests below leave alone
        match scrutinee {
            Expr::Asm { block, .. } => self.asm_block(block, &scope, out)?,
            e => self.load_value(e, out)?,
        }
        for (i, v) in values.iter().enumerate() {
            match v {
                Some((lo, hi)) if lo == hi => {
                    out.push(format!("eqimm32 $d0, {lo}"));
                    out.push(format!("cjump {base}.{i}"));
                }
                Some((lo, hi)) => {
                    // lo <= v <= hi, as unsigned compares
                    let next = format!("{base}.{i}.next");
                    if *lo != 0 {
                        out.push(format!("ltimm32 $d0, {lo}"));
                        out.push(format!("cjump {next}"));
                    }
                    if *hi as u128 >= u32::MAX as u128 {
                        out.push(format!("jump {base}.{i}"));
                    } else {
                        out.push(format!("leimm32 $d0, {hi}"));
                        out.push(format!("cjump {base}.{i}"));
                    }
                    out.push(format!("{next}:"));
                }
                None => {}
            }
        }
        let default = default.unwrap();
        out.push(format!("jump {base}.{default}"));
        for (i, arm) in arms.iter().enumerate() {
            out.push(format!("{base}.{i}:"));
            ok &= self.fn_block(&arm.body, out).is_ok();
            if i != default {
                out.push(format!("jump {base}.end"));
            }
        }
        out.push(format!("{base}.end:"));
        ok.then_some(()).ok_or(Abort)
    }

    /// a `match` pattern bound: a compile-time int that fits in 32 bits
    fn pattern_int(&mut self, e: &'a Expr, scope: &Scope, ok: &mut bool) -> Option<i128> {
        match self.eval(e, scope) {
            Ok(Value::Int(n)) if (i32::MIN as i128..=u32::MAX as i128).contains(&n) => Some(n),
            Ok(Value::Int(n)) => {
                *ok = false;
                self.fail::<()>(e.span(), format!("pattern {n} does not fit in 32 bits")).ok();
                None
            }
            Ok(v) => {
                *ok = false;
                self.fail::<()>(
                    e.span(),
                    format!(
                        "a `match` pattern must be a compile-time int, found {}{}",
                        v.type_name(),
                        v.link_note()
                    ),
                )
                .ok();
                None
            }
            Err(Abort) => {
                *ok = false;
                None
            }
        }
    }

    /// `const for var : a < b { body }` (or `<=`): the body once per `var` in
    /// `a..b`, both bounds compile-time ints
    fn unroll(
        &mut self,
        var: &Ident,
        start: &'a Expr,
        cond: &'a Expr,
        body: &'a Block,
        out: &mut Vec<String>,
    ) -> Res<()> {
        if self.decls.contains_key(var.name.as_str()) {
            return self.fail(
                &var.span,
                format!("loop variable `{}` shadows a declaration", var.name),
            );
        }
        let Expr::Binary { op, rhs: bound, .. } = cond else {
            unreachable!()
        };
        let scope = self.locals.clone();
        let int = |me: &mut Self, e: &'a Expr, what: &str| match me.eval(e, &scope)? {
            Value::Int(n) => Ok(n),
            v => me.fail(
                e.span(),
                format!(
                    "the {what} of a `const for` must be a compile-time int, found {}{}",
                    v.type_name(),
                    v.link_note()
                ),
            ),
        };
        let lo = int(self, start, "start")?;
        let mut hi = int(self, bound, "bound")?;
        if matches!(op, BinOp::Le) {
            hi += 1;
        }
        let n = (hi - lo).max(0);
        if n > MAX_UNROLL {
            return self.fail(
                bound.span(),
                format!("unrolled loop too large: {n} iterations, at most {MAX_UNROLL}"),
            );
        }
        self.unrolled += n as u64;
        if self.unrolled > self.max_unroll {
            return self.fail_note(
                bound.span(),
                format!(
                    "too many unrolled iterations in `{}`: {} so far, at most {}",
                    self.cur_fn_name, self.unrolled, self.max_unroll
                ),
                "nested `const for` loops multiply; use a runtime `for` for the inner one (the limit is per fn, set OAKC_MAX_UNROLL to change it)",
            );
        }
        let outer = self.locals.get(&var.name).cloned();
        let mut ok = true;
        for k in lo..lo + n {
            self.locals.insert(var.name.clone(), Value::Int(k));
            self.labels += 1;
            let next = format!(".cfor{}.next", self.labels);
            self.conts.push(next.clone());
            let from = out.len();
            ok &= self.fn_block(body, out).is_ok();
            self.conts.pop();
            // the label only appears when some `continue` jumps to it
            let jump = format!("jump {next}");
            if out[from..].contains(&jump) {
                out.push(format!("{next}:"));
            }
            if !ok {
                break;
            }
        }
        match outer {
            Some(v) => self.locals.insert(var.name.clone(), v),
            None => self.locals.remove(&var.name),
        };
        ok.then_some(()).ok_or(Abort)
    }

    // ---- control flow ----

    fn flow_block(&mut self, b: &'a Block) -> Flow {
        let mut state = Flow::Falls;
        for s in &b.stmts {
            match self.flow_stmt(s) {
                Flow::Stops => return Flow::Stops,
                Flow::Unknown => state = Flow::Unknown,
                Flow::Falls => {}
            }
        }
        state
    }

    fn flow_if(&mut self, i: &'a If<Block>) -> Flow {
        let then = self.flow_block(&i.then);
        match &i.otherwise {
            None => Flow::Falls,
            Some(Else::Block(b)) => then.any(self.flow_block(b)),
            Some(Else::If(n)) => then.any(self.flow_if(n)),
        }
    }

    fn flow_stmt(&mut self, s: &'a Stmt) -> Flow {
        match s {
            Stmt::Return { .. } | Stmt::Break(_) | Stmt::Continue(_) => Flow::Stops,
            Stmt::Block(b) => self.flow_block(b),
            Stmt::If(i) => self.flow_if(i),
            Stmt::ConstIf(i) => {
                // pick the branch if it can be decided; a failed evaluation
                // was reported (or is the loop variable of a `const for`)
                let before = self.diags.len();
                let scope = self.locals.clone();
                let chosen = self.select(i, &scope);
                self.diags.truncate(before);
                match chosen {
                    Ok(Some(b)) => self.flow_block(b),
                    Ok(None) => Flow::Falls,
                    Err(_) => Flow::Unknown,
                }
            }
            Stmt::Loop { body, .. } => {
                if Self::has_break(body) {
                    Flow::Falls
                } else {
                    Flow::Stops
                }
            }
            Stmt::While { cond, body, .. } => {
                // only a literal condition is trusted: a local is out of scope here
                let forever = !Self::has_break(body) && matches!(cond, Expr::Int { value, .. } if *value != 0);
                if forever { Flow::Stops } else { Flow::Falls }
            }
            Stmt::ForRange { konst: true, .. } => Flow::Unknown,
            Stmt::ForRange { .. } => Flow::Falls,
            Stmt::Match { arms, .. } => {
                let mut flow = Flow::Stops;
                let mut default = false;
                for a in arms {
                    default |= matches!(a.pattern, MatchPattern::Default(_));
                    flow = flow.any(self.flow_block(&a.body));
                }
                if default { flow } else { Flow::Falls }
            }
            Stmt::Asm(b) => {
                if self.asm_stops(b, 0) { Flow::Stops } else { Flow::Falls }
            }
            Stmt::Macro(m) => {
                if self.macro_stops(m, 0) { Flow::Stops } else { Flow::Falls }
            }
            Stmt::Assign { .. } | Stmt::Let { .. } | Stmt::OpAssign { .. } | Stmt::Expr(_) => {
                Flow::Falls
            }
        }
    }

    /// does a `break` in `b` leave the loop whose body this is?
    fn has_break(b: &Block) -> bool {
        fn stmt(s: &Stmt) -> bool {
            match s {
                Stmt::Break(_) => true,
                Stmt::Block(b) => has(b),
                Stmt::If(i) | Stmt::ConstIf(i) => iff(i),
                Stmt::ForRange { konst: true, body, .. } => has(body),
                Stmt::Match { arms, .. } => arms.iter().any(|a| has(&a.body)),
                _ => false,
            }
        }
        fn iff(i: &If<Block>) -> bool {
            has(&i.then)
                || match &i.otherwise {
                    None => false,
                    Some(Else::Block(b)) => has(b),
                    Some(Else::If(n)) => iff(n),
                }
        }
        fn has(b: &Block) -> bool {
            b.stmts.iter().any(stmt)
        }
        has(b)
    }

    /// does asm never fall through: a `ret`, `jump`, `iret`, the halt write
    /// `ctlw $cflags`, or `report`, anywhere in it (including in the asm fns it
    /// expands)? Conservative: any one of them counts.
    fn asm_stops(&self, b: &AsmBlock, depth: usize) -> bool {
        b.stmts.iter().any(|s| match s {
            AsmStmt::Block(b) => self.asm_stops(b, depth),
            AsmStmt::Macro(m) => self.macro_stops(m, depth),
            AsmStmt::Report { .. } => true,
            AsmStmt::Assign { .. } => false,
            AsmStmt::If(i) => {
                fn walk(c: &Compiler, i: &If<AsmBlock>, depth: usize) -> bool {
                    c.asm_stops(&i.then, depth)
                        || match &i.otherwise {
                            None => false,
                            Some(Else::Block(b)) => c.asm_stops(b, depth),
                            Some(Else::If(n)) => walk(c, n, depth),
                        }
                }
                walk(self, i, depth)
            }
            AsmStmt::Insn { mnemonic, operands, .. } => {
                matches!(mnemonic.name.as_str(), "ret" | "jump" | "jumpshort" | "iret")
                    || (mnemonic.name == "ctlw"
                        && operands.iter().any(|o| {
                            matches!(o, Expr::Register { name, .. } if name.eq_ignore_ascii_case("cflags"))
                        }))
            }
        })
    }

    fn macro_stops(&self, m: &MacroCall, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        match self.decls.get(m.name.name.as_str()).map(|d| &d.kind) {
            Some(DeclKind::Asm(a)) => self.asm_stops(&a.body, depth + 1),
            _ => false,
        }
    }

    // ---- runtime primitives ----

    /// `STATIC = value`, `STATIC[i] = value` or `STATIC[i].field.sub = value`:
    /// a store into a static, as wide as the place's type (a bit-field of a
    /// union is a read-modify-write). The indices are compile-time; a 32-bit
    /// value is compile-time too, and may name an fn.
    fn assign(
        &mut self,
        target: &'a Expr,
        value: &'a Expr,
        _span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let loc = self.place_loc(target)?;
        // `&place` is checked against the target here, once
        let rf = match value {
            Expr::Ref { place, span } => Some(self.reference(target, place, span)?),
            _ => None,
        };
        if !loc.idx.is_empty() {
            return self.store_dyn(&loc, value, out);
        }
        if loc.bits != 32 || loc.field.is_some() {
            // a sub-word or a bit-field: sized by the type, see `store_value`
            let at = Where::Static(loc.addr());
            return self.store_value(&at, loc.bits, loc.field.as_ref(), value, out);
        }
        let (name, offset) = (loc.name, loc.offset);
        let dyn_ref = matches!(&rf, Some((_, idx)) if !idx.is_empty());

        if matches!(value, Expr::Call { .. }) || self.is_runtime(value) || dyn_ref {
            self.load_value(value, out)?;
            let addr = if offset == 0 {
                name
            } else {
                format!("{name} + {offset}")
            };
            out.push(format!("movimm32 $d1, {addr}"));
            out.push("store32 $d1, $d0".into());
            return Ok(());
        }

        // an fn name as a value is its address
        let v = match value {
            Expr::Ref { .. } => rf.unwrap().0,
            Expr::Name(n)
                if matches!(
                    self.decls.get(n.name.as_str()).map(|d| &d.kind),
                    Some(DeclKind::Fn(_))
                ) =>
            {
                n.name.clone()
            }
            _ => self.mem_const(value)?,
        };
        let addr = if offset == 0 {
            name
        } else {
            format!("{name} + {offset}")
        };
        out.push(format!("movimm32 $d1, {addr}"));
        out.push(format!("movimm32 $d0, {v}"));
        out.push("store32 $d1, $d0".into());
        Ok(())
    }

    /// Store `value` into the word `loc`, whose address has a runtime index:
    /// the value is computed first, into `$d0` (a bit-field's already cut to
    /// width and shifted), and kept in `$d3` while the address is computed
    /// into `$d0` and moved to `$d1`; then `store $d1, $d3`, or for a
    /// bit-field the read-modify-write of `store_value`, in `$d2`.
    fn store_dyn(&mut self, loc: &Loc<'a>, value: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let field = loc.field.as_ref().filter(|f| f.width < loc.bits);
        match field {
            Some(f) => self.load_field_value(f, value, out)?,
            None => {
                self.load_sized(value, loc.field.as_ref().map_or(loc.bits, |f| f.width), out)?
            }
        }
        out.push("mov32 $d3, $d0".into());
        self.dyn_addr(&loc.name, loc.offset, &loc.idx, out)?;
        out.push("mov32 $d1, $d0".into());
        match field {
            None => out.push(format!("{} $d1, $d3", store_inst(loc.bits))),
            Some(f) => {
                let max = (1u64 << f.width) - 1;
                let word = if loc.bits == 32 { u32::MAX as u64 } else { (1u64 << loc.bits) - 1 };
                out.push(format!("{} $d2, $d1", load_inst(loc.bits)));
                out.push(format!("andimm32 $d2, {}", !(max << f.shift) & word));
                out.push("or32 $d2, $d3".into());
                out.push(format!("{} $d1, $d2", store_inst(loc.bits)));
            }
        }
        Ok(())
    }

    /// `$d0` = `value` cut to the width of the bit-field `f` and shifted into
    /// place; a constant is folded and must fit, a runtime value is masked
    fn load_field_value(&mut self, f: &FieldInfo, value: &'a Expr, out: &mut Vec<String>) -> Res<()> {
        let max = (1u64 << f.width) - 1;
        match self.store_const(value)? {
            Some(i) if !(0..=max as i128).contains(&i) => {
                return self.fail(
                    value.span(),
                    format!("{i} does not fit in `{}`, which is {} bit(s) wide (max {max})", f.name, f.width),
                );
            }
            Some(i) => out.push(format!("movimm32 $d0, {}", (i as u64) << f.shift)),
            None => {
                self.load_value(value, out)?;
                out.push(format!("andimm32 $d0, {max}"));
                if f.shift > 0 {
                    out.push(format!("shlimm $d0, {}", f.shift));
                }
            }
        }
        Ok(())
    }

    /// `{: Union .a = x, .b = 1}` where some field value is a runtime value,
    /// left in `$d0`. The constant fields are folded into one immediate (they
    /// must fit, like in a compile-time literal); each runtime value is
    /// masked to its field's width (an oversized one is cut, not an error),
    /// shifted into place and OR-ed into `$d4`. A field value cannot call an
    /// fn, and only an int goes in a field of a runtime literal.
    fn runtime_union_literal(&mut self, ty: &'a Ident, fields: &'a [FieldInit], out: &mut Vec<String>) -> Res<()> {
        let info = self.union_info(&ty.name, &ty.span)?;
        let mut ok = true;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut bits: i128 = 0;
        let mut dynamic = Vec::new();
        for f in fields {
            let Some(fi) = info.fields.iter().find(|x| x.name == f.name.name) else {
                self.report(&f.name.span, format!("union `{}` has no field `{}`", ty.name, f.name.name));
                ok = false;
                continue;
            };
            if !seen.insert(&f.name.name) {
                self.report(&f.name.span, format!("field `{}` is set twice", f.name.name));
                ok = false;
                continue;
            }
            if self.is_runtime(&f.value) {
                if self.has_call(&f.value) {
                    self.report(
                        f.value.span(),
                        "a field of a runtime literal cannot call an fn, put the call in a `let` first",
                    );
                    ok = false;
                } else {
                    dynamic.push((fi.clone(), &f.value));
                }
                continue;
            }
            let scope = self.locals.clone();
            match self.eval(&f.value, &scope) {
                Ok(Value::Int(i)) if (0..=(1i128 << fi.width) - 1).contains(&i) => bits |= i << fi.shift,
                Ok(Value::Int(i)) => {
                    self.report(
                        f.value.span(),
                        format!(
                            "{i} does not fit in `{}.{}`, which is {} bit(s) wide (max {})",
                            ty.name, f.name.name, fi.width, (1i128 << fi.width) - 1
                        ),
                    );
                    ok = false;
                }
                Ok(v) => {
                    self.report(
                        f.value.span(),
                        format!(
                            "field `{}` must be an int in a literal with runtime fields, found {}",
                            f.name.name,
                            v.type_name()
                        ),
                    );
                    ok = false;
                }
                Err(Abort) => ok = false,
            }
        }
        if !ok {
            return Err(Abort);
        }
        out.push(format!("movimm32 $d4, {bits}"));
        for (fi, v) in dynamic {
            self.load_value(v, out)?;
            if fi.width < 32 {
                out.push(format!("andimm32 $d0, {}", (1u64 << fi.width) - 1));
            }
            if fi.shift > 0 {
                out.push(format!("shlimm $d0, {}", fi.shift));
            }
            out.push("or32 $d4, $d0".into());
        }
        out.push("mov32 $d0, $d4".into());
        Ok(())
    }

    /// `ptrTarget = &place`: the text of the address `static + offset`, and the
    /// runtime indices to add to it, if any. The target must be a pointer, to
    /// the place's type if it says so.
    fn reference(&mut self, target: &'a Expr, place: &'a Expr, span: &Span) -> Res<(String, Idx<'a>)> {
        let mut root = place;
        while let Expr::Index { base, .. } | Expr::Field { base, .. } = root {
            root = base;
        }
        if !matches!(root, Expr::Name(_)) {
            return self.fail(
                span,
                "`&` needs a static, or an element or field of one",
            );
        }
        let (name, offset, ty, len, idx) = self.place_of(place)?;
        let desc = self.describe(place);
        if len.is_some() {
            return self.fail(span, format!("`{desc}` is an array, index it first"));
        }
        let (_, _, target_ty, _, _) = self.place_of(target)?;
        if target_ty != "ptr" {
            let t = self.describe(target);
            return self.fail(
                target.span(),
                format!("`{t}` is a `{target_ty}`, not a pointer, it cannot hold `&{desc}`"),
            );
        }
        // only a plain static still has its declared `ptr T`
        let pointee = match target {
            Expr::Name(n) => match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                Some(DeclKind::Static(s)) => s.ty.pointee.as_ref().map(|p| p.name.name.clone()),
                _ => None,
            },
            _ => None,
        };
        if let Some(p) = pointee
            && p != ty
        {
            let t = self.describe(target);
            return self.fail(
                span,
                format!("`{t}` points to `{p}`, but `&{desc}` is a pointer to `{ty}`"),
            );
        }
        let at = if offset == 0 {
            name
        } else {
            format!("{name} + {offset}")
        };
        Ok((at, idx))
    }

    /// whether evaluating `e` calls an fn (which clobbers every register)
    fn has_call(&self, e: &Expr) -> bool {
        match e {
            Expr::Call { .. } => true,
            Expr::Unary { operand, .. } => self.has_call(operand),
            Expr::Binary { lhs, rhs, .. } => self.has_call(lhs) || self.has_call(rhs),
            Expr::Index { base, index, .. } => self.has_call(base) || self.has_call(index),
            Expr::Field { base, .. } => self.has_call(base),
            _ => false,
        }
    }

    /// Put the address of the place `name + offset` plus the runtime indices
    /// in `$d0`: each index is computed and scaled by its element size (see
    /// `scale_d0`), the sum added to the label. Clobbers `$d0`-`$d2`, and
    /// `$d4` for more than one index; `$d3` is left alone. No bounds check.
    /// A name marked `*` is a `ptr` static: the sum is added to the address
    /// the static holds, plus `offset`. A name marked `@` is a `let` local
    /// holding a pointer, `@slot`, used the same way. An index whose type
    /// starts with `\0` is a marker, not an index: the word at the address
    /// computed so far (plus the byte offset after the `\0`) is a pointer,
    /// and the indices after the marker are added to it instead.
    fn dyn_addr(&mut self, name: &str, offset: i128, idx: &Idx<'a>, out: &mut Vec<String>) -> Res<()> {
        if let Some(k) = idx.iter().rposition(|(_, t)| t.starts_with('\0')) {
            let pre: i128 = idx[k].1[1..].parse().unwrap_or(0);
            if k == 0 && !name.starts_with(['*', '@']) {
                out.push(format!(
                    "movimm32 $d0, {}",
                    if pre == 0 { name.to_string() } else { format!("{name} + {pre}") }
                ));
            } else {
                self.dyn_addr(name, pre, &idx[..k].to_vec(), out)?;
            }
            out.push("mov32 $d1, $d0".into());
            out.push("load32 $d0, $d1".into());
            // the pointer waits on the stack while the later indices are computed
            self.push_d0(out);
            self.sum_idx(&idx[k + 1..], out)?;
            out.push("mov32 $d1, $sp".into());
            out.push("load32 $d1, $d1".into());
            out.push("add $sp, 4".into());
            self.pushed -= 1;
            out.push("add32 $d0, $d1".into());
            if offset != 0 {
                out.push(format!("addimm32 $d0, {offset}"));
            }
            return Ok(());
        }
        self.sum_idx(idx, out)?;
        if let Some(slot) = name.strip_prefix('@') {
            self.slot_addr(slot.parse().unwrap_or(0), out);
            out.push("load32 $d1, $d1".into());
            out.push("add32 $d0, $d1".into());
            if offset != 0 {
                out.push(format!("addimm32 $d0, {offset}"));
            }
            return Ok(());
        }
        if let Some(p) = name.strip_prefix('*') {
            out.push(format!("movimm32 $d1, {p}"));
            out.push("load32 $d1, $d1".into());
            out.push("add32 $d0, $d1".into());
            if offset != 0 {
                out.push(format!("addimm32 $d0, {offset}"));
            }
            return Ok(());
        }
        out.push(format!(
            "movimm32 $d1, {}",
            if offset == 0 { name.to_string() } else { format!("{name} + {offset}") }
        ));
        out.push("add32 $d0, $d1".into());
        Ok(())
    }

    /// `$d0` = the sum of the indices, each scaled by its element size
    fn sum_idx(&mut self, idx: &[(&'a Expr, String)], out: &mut Vec<String>) -> Res<()> {
        for (k, (e, ty)) in idx.iter().enumerate() {
            self.load_value(e, out)?;
            self.scale_d0(ty, e.span(), out)?;
            if k + 1 < idx.len() {
                out.push(format!("{} $d4, $d0", if k == 0 { "mov32" } else { "add32" }));
            } else if k > 0 {
                out.push("add32 $d0, $d4".into());
            }
        }
        Ok(())
    }

    /// Resolve a place in a static: the static it lies in, the byte offset
    /// into it, and the one word there: a `u8`, `u16`, `u32`, pointer or union,
    /// or a bit-field of a union.
    fn place_loc(&mut self, target: &'a Expr) -> Res<Loc<'a>> {
        if let Expr::Field { base, name, span } = target {
            let (sname, offset, ty, len, idx) = self.place_of(base)?;
            if len.is_none() && matches!(self.decls.get(ty.as_str()).map(|d| &d.kind), Some(DeclKind::Union(_))) {
                let info = self.union_info(&ty, span)?;
                let Some(f) = info.fields.iter().find(|x| x.name == name.name) else {
                    return self.fail(&name.span, format!("union `{ty}` has no field `{}`", name.name));
                };
                return Ok(Loc {
                    name: sname,
                    offset,
                    bits: info.bits,
                    field: Some(f.clone()),
                    idx,
                });
            }
        }
        let (name, offset, ty, len, idx) = self.place_of(target)?;
        let desc = self.describe(target);
        if len.is_some() {
            return self.fail(
                target.span(),
                format!("`{desc}` is an array, assign to an element"),
            );
        }
        if self.is_struct(&ty) {
            return self.fail(
                target.span(),
                format!("`{desc}` is a `{ty}`, assign to one of its fields"),
            );
        }
        let bits = self.name_bits(&ty, target.span())?;
        Ok(Loc {
            name,
            offset,
            bits,
            field: None,
            idx,
        })
    }

    /// the type of a place, found without compiling it: a static, an element
    /// or field of one, or a `let` local holding a pointer. A pointer's
    /// pointee is only known one level deep.
    fn place_ty(&self, e: &Expr) -> Option<PlaceTy> {
        match e {
            Expr::Cast { ty, .. } => Self::cast_pointee(ty).map(|p| PlaceTy {
                ty: "ptr".into(),
                pointee: Some(p),
                array: false,
            }),
            Expr::Name(n) => {
                if self.locals.contains_key(&n.name) {
                    return None;
                }
                if self.slots.contains_key(&n.name) {
                    return self.ptrs.get(&n.name).map(|p| PlaceTy {
                        ty: "ptr".into(),
                        pointee: Some(p.clone()),
                        array: false,
                    });
                }
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Static(s)) => Some(PlaceTy {
                        ty: s.ty.name.name.clone(),
                        pointee: s.ty.pointee.as_ref().map(|p| p.name.name.clone()),
                        array: s.ty.len.is_some(),
                    }),
                    _ => None,
                }
            }
            Expr::Index { base, .. } => {
                let b = self.place_ty(base)?;
                if b.array {
                    Some(PlaceTy { array: false, ..b })
                } else if b.ty == "ptr" {
                    Some(PlaceTy { ty: b.pointee?, pointee: None, array: false })
                } else {
                    None
                }
            }
            Expr::Field { base, name, .. } => {
                let b = self.place_ty(base)?;
                if b.array {
                    return None;
                }
                let Some(Some(info)) = self.structs.get(&b.ty) else {
                    return None;
                };
                let m = info.fields.iter().find(|x| x.name == name.name)?;
                Some(PlaceTy { ty: m.ty.clone(), pointee: m.pointee.clone(), array: m.len.is_some() })
            }
            _ => None,
        }
    }

    /// the `T` of `e` if it is a single pointer `ptr T`: a place that holds one
    fn ptr_place_pointee(&self, e: &Expr) -> Option<String> {
        self.place_ty(e).filter(|t| t.ty == "ptr" && !t.array).and_then(|t| t.pointee)
    }

    /// the checks on `P[i]` through a pointer to `elem`
    fn check_ptr_index(&mut self, desc: &str, elem: &str, index: &Expr) -> Res<()> {
        if elem == "opaque" {
            return self.fail(index.span(), format!("`{desc}` points to `opaque`, it cannot be indexed"));
        }
        if self.has_call(index) {
            return self.fail(index.span(), "an index cannot contain a call, put it in a `let` first");
        }
        Ok(())
    }

    /// the source-ish name of a place, for messages
    fn describe(&self, e: &Expr) -> String {
        match e {
            Expr::Name(n) => n.name.clone(),
            Expr::Index { base, .. } => self.describe(base),
            Expr::Field { base, name, .. } => format!("{}.{}", self.describe(base), name.name),
            _ => String::new(),
        }
    }

    /// `n` was used as a place but is no static
    fn not_a_static<T>(&mut self, n: &Ident) -> Res<T> {
        let name = n.name.as_str();
        if self.slots.contains_key(name) {
            return self.fail_note(
                &n.span,
                format!("`{name}` is a local word, it has no fields or elements"),
                format!("a `let` holding an element loaded by value (`let {name} = T[i]`) keeps only its word; point at the element instead with `let {name} = &T[i]`"),
            );
        }
        if self.locals.contains_key(name) {
            return self.fail(&n.span, format!("`{name}` is a compile-time local, not a static"));
        }
        if STMT_KEYWORDS.contains(&name) {
            return self.fail_note(
                &n.span,
                format!("`{name}` is a keyword and no name is declared with it"),
                format!("use `let {name} = ...` first if you meant a local of that name, or pick another name"),
            );
        }
        if !self.decls.contains_key(name) {
            return self.fail(&n.span, format!("unknown name `{name}`"));
        }
        self.fail(&n.span, format!("`{name}` is not a static"))
    }

    /// (static, byte offset, type, array length) of a place expression
    fn place_of(&mut self, e: &'a Expr) -> Res<(String, i128, String, Option<u32>, Idx<'a>)> {
        match e {
            Expr::Name(n) => {
                let Some(DeclKind::Static(s)) = self.decls.get(n.name.as_str()).map(|d| &d.kind)
                else {
                    return self.not_a_static(n);
                };
                let len = match &s.ty.len {
                    Some(l) => Some(self.array_len(l)?),
                    None => None,
                };
                Ok((n.name.clone(), 0, s.ty.name.name.clone(), len, Vec::new()))
            }
            Expr::Index { base, index, .. } => {
                // `p[i]` on a `let` local holding a `ptr T`
                if let Expr::Name(n) = &**base
                    && !self.locals.contains_key(&n.name)
                    && let Some(&slot) = self.slots.get(&n.name)
                {
                    let Some(elem) = self.ptrs.get(&n.name).cloned() else {
                        return self.fail(
                            base.span(),
                            format!(
                                "`{0}` is a local that is not known to hold a pointer (`ptr T`), so it cannot be indexed",
                                n.name
                            ),
                        );
                    };
                    self.check_ptr_index(&n.name, &elem, index)?;
                    return Ok((format!("@{slot}"), 0, elem.clone(), None, vec![(&**index, elem)]));
                }
                let (name, offset, ty, len, mut idx) = self.place_of(base)?;
                let desc = self.describe(base);
                let Some(len) = len else {
                    // `P[i]` on a place holding a `ptr T` (a static, a field, an
                    // element of an array of pointers): the element `i` `T`s past
                    // the address it holds, always computed at runtime
                    if let Some(elem) = self.ptr_place_pointee(base) {
                        self.check_ptr_index(&desc, &elem, index)?;
                        if idx.is_empty() && offset == 0 {
                            // a plain `ptr` static: marked `*`, see `dyn_addr`
                            idx.push((&**index, elem.clone()));
                            return Ok((format!("*{name}"), 0, elem, None, idx));
                        }
                        // the pointer is itself found at a computed address:
                        // a marker (see `dyn_addr`) separates the two
                        idx.push((&**base, format!("\0{offset}")));
                        idx.push((&**index, elem.clone()));
                        return Ok((name, 0, elem, None, idx));
                    }
                    return self.fail(index.span(), format!("`{desc}` is not an array"));
                };
                let (size, _) = self.type_size_align(&Ident {
                    name: ty.clone(),
                    span: index.span().clone(),
                })?;
                if self.is_runtime(index) {
                    // not known to the compiler: added to the address at runtime
                    if self.has_call(index) {
                        return self.fail(
                            index.span(),
                            "an index cannot contain a call, put it in a `let` first",
                        );
                    }
                    idx.push((&**index, ty.clone()));
                    return Ok((name, offset, ty, None, idx));
                }
                let scope = self.locals.clone();
                let i = match self.eval(index, &scope)? {
                    Value::Int(n) if n >= 0 => n,
                    v @ (Value::Addr(..) | Value::Link(_)) => {
                        return self.fail(
                            index.span(),
                            format!(
                                "an index must be an int, found {}: a link-time address is not a number the compiler can index with; compute it at runtime, e.g. `IMAGE_END! >> 12`",
                                v.type_name()
                            ),
                        );
                    }
                    v => {
                        return self.fail(
                            index.span(),
                            format!(
                                "an index must be a non-negative int, found {}",
                                v.type_name()
                            ),
                        );
                    }
                };
                if i >= len as i128 {
                    return self.fail(
                        index.span(),
                        format!("index {i} is out of range, `{desc}` has {len} element(s)"),
                    );
                }
                Ok((name, offset + i * size as i128, ty, None, idx))
            }
            Expr::Field {
                base,
                name: field,
                span,
            } => {
                let (name, offset, ty, len, idx) = self.place_of(base)?;
                let desc = self.describe(base);
                if len.is_some() {
                    return self.fail(span, format!("`{desc}` is an array, index it first"));
                }
                if !matches!(
                    self.decls.get(ty.as_str()).map(|d| &d.kind),
                    Some(DeclKind::Struct(_))
                ) {
                    return self.fail(span, format!("`{desc}` is a `{ty}`, not a struct"));
                }
                let info = self.struct_info(&ty, span)?;
                let Some(m) = info.fields.iter().find(|x| x.name == field.name) else {
                    return self.fail(
                        &field.span,
                        format!("struct `{ty}` has no field `{}`", field.name),
                    );
                };
                Ok((name, offset + m.offset as i128, m.ty.clone(), m.len, idx))
            }
            Expr::Cast { span, .. } => self.fail(
                span,
                "a cast is a value, not a place: put it in a `let` first (`let p = x as ptr T`), then index it or read its fields",
            ),
            e => self.fail(
                e.span(),
                "can only assign to a static, or an element or field of one",
            ),
        }
    }

    /// A compile-time word, as the text of an immediate.
    fn mem_const(&mut self, e: &Expr) -> Res<String> {
        let scope = self.locals.clone();
        match self.eval(e, &scope)? {
            Value::Int(i) if (-(1i128 << 31)..=u32::MAX as i128).contains(&i) => Ok(i.to_string()),
            Value::Int(i) => self.fail(e.span(), format!("value {i} does not fit in 32 bits")),
            a @ (Value::Addr(..) | Value::Link(_)) => Ok(a.to_string()),
            v => self.fail(
                e.span(),
                format!("the value must be an int, found {}", v.type_name()),
            ),
        }
    }

    /// push `$d0` as a word of a call being built
    fn push_d0(&mut self, out: &mut Vec<String>) {
        out.push("subimm32 $sp, 4".into());
        out.push("store32 $sp, $d0".into());
        self.pushed += 1;
    }

    /// `f(a, b)` for a plain fn with a return type, leaving the result in `$d0`.
    /// Calling convention (the ISA's `call` only pushes the return address and
    /// `ret` only pops it, so `docs/calling-convention.md`'s fp handling does
    /// not apply): the caller evaluates the arguments left to right, pushing
    /// each as a word, runs `call`, then pops them with `add $sp, 4*n`. The
    /// callee copies them into its first slots. Every register (`$d0`-`$d4`)
    /// is clobbered by a call; the result comes back in `$d0`.
    fn call_expr(
        &mut self,
        callee: &'a Expr,
        args: &'a [Expr],
        span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        self.call_inner(callee, args, span, false, out)
    }

    /// a call statement: the result, if the fn has one, is discarded
    fn call_stmt(
        &mut self,
        callee: &'a Expr,
        args: &'a [Expr],
        span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        self.call_inner(callee, args, span, true, out)
    }

    /// `callee` is called through a fn pointer: not a fn's name, or the name
    /// of a local or static of a `fn(..)` type
    fn is_indirect(&self, callee: &Expr) -> bool {
        let Expr::Name(n) = callee else {
            return self.sig_of(callee).is_some();
        };
        if self.locals.contains_key(&n.name) {
            return false;
        }
        if self.slots.contains_key(&n.name) {
            return self.fnsigs.contains_key(&n.name);
        }
        matches!(self.decls.get(n.name.as_str()).map(|d| &d.kind),
            Some(DeclKind::Static(s)) if s.ty.sig.is_some() && s.ty.len.is_none())
    }

    /// the signature of a fn as a pointer to it: `None` for a `nude` fn and for
    /// a `thin` one that takes or returns anything, which cannot be called
    /// through a pointer
    fn fn_decl_sig(&self, f: &DeclFn) -> Option<FnSig> {
        if f.nude.is_some() || (f.thin.is_some() && (!f.params.is_empty() || f.ret.is_some())) {
            return None;
        }
        let params = f
            .params
            .iter()
            .map(|p| {
                p.ty.clone().unwrap_or_else(|| TypeRef {
                    name: Ident { name: "u32".into(), span: p.name.span.clone() },
                    len: None,
                    pointee: None,
                    sig: None,
                    span: p.name.span.clone(),
                })
            })
            .collect();
        Some(FnSig { params, ret: f.ret.clone() })
    }

    /// the signature of the fn pointer `e` is, if that is known: a fn's name
    /// or `@name`, a fn-typed parameter, `let`, static or element of a static
    /// array, or the result of a call of a fn that returns one
    fn sig_of(&self, e: &Expr) -> Option<FnSig> {
        match e {
            Expr::AddrOf { name, .. } => match self.decls.get(name.name.as_str()).map(|d| &d.kind) {
                Some(DeclKind::Fn(f)) => self.fn_decl_sig(f),
                _ => None,
            },
            Expr::Name(n) => {
                if self.locals.contains_key(&n.name) {
                    return None;
                }
                if self.slots.contains_key(&n.name) {
                    return self.fnsigs.get(&n.name).cloned();
                }
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Fn(f)) => self.fn_decl_sig(f),
                    Some(DeclKind::Static(s)) if s.ty.len.is_none() => s.ty.sig.as_deref().cloned(),
                    _ => None,
                }
            }
            Expr::Index { base, .. } => {
                let Expr::Name(n) = &**base else { return None };
                if self.locals.contains_key(&n.name) || self.slots.contains_key(&n.name) {
                    return None;
                }
                match self.decls.get(n.name.as_str()).map(|d| &d.kind) {
                    Some(DeclKind::Static(s)) if s.ty.len.is_some() => s.ty.sig.as_deref().cloned(),
                    _ => None,
                }
            }
            Expr::Call { callee, .. } => {
                self.sig_of(callee)?.ret?.sig.map(|s| *s)
            }
            _ => None,
        }
    }

    /// `fn(A, B) R`, as written
    fn sig_text(sig: &FnSig) -> String {
        fn ty(t: &TypeRef) -> String {
            match (&t.sig, &t.pointee) {
                (Some(s), _) => Compiler::sig_text(s),
                (None, Some(p)) => format!("ptr {}", ty(p)),
                _ => t.name.name.clone(),
            }
        }
        let params: Vec<_> = sig.params.iter().map(ty).collect();
        match &sig.ret {
            Some(r) => format!("fn({}) {}", params.join(", "), ty(r)),
            None => format!("fn({})", params.join(", ")),
        }
    }

    /// `v` is stored where a `sig` fn pointer goes (assigned, passed,
    /// returned): it must be a fn of that signature, `null` or 0. Anything
    /// else of unknown type (a word read from memory) is taken as is.
    fn check_fn_value(&mut self, sig: &FnSig, v: &Expr) {
        let want = Self::sig_text(sig);
        if let Some(found) = self.sig_of(v) {
            let found = Self::sig_text(&found);
            if found != want {
                self.report(v.span(), format!("expected a `{want}`, found a `{found}`"));
            }
            return;
        }
        let fn_name = match v {
            Expr::Name(n) | Expr::AddrOf { name: n, .. }
                if !self.locals.contains_key(&n.name) && !self.slots.contains_key(&n.name) =>
            {
                Some(n)
            }
            _ => None,
        };
        if let Some(n) = fn_name
            && let Some(DeclKind::Fn(f)) = self.decls.get(n.name.as_str()).map(|d| &d.kind)
        {
            let why = if f.nude.is_some() { "a `nude` fn has no calling convention" } else { "a `thin` fn has no frame to take arguments or a result" };
            self.report(v.span(), format!("fn `{}` cannot be a `{want}`: {why}", n.name));
            return;
        }
        match v {
            Expr::Int { value, .. } if *value != 0 => {
                self.report(v.span(), format!("expected a `{want}`, found the int {value}"));
            }
            Expr::Name(n) if self.is_null(&n.name) => {}
            Expr::Str { .. } => {
                self.report(v.span(), format!("expected a `{want}`, found a string"));
            }
            _ => {}
        }
    }

    /// `p(a, b)` through a fn pointer, with the standard convention: the
    /// arguments are pushed left to right, then the callee is read into `$d0`
    /// and called with `callreg` (which pushes the return address), then the
    /// arguments are popped; the result is in `$d0`.
    fn indirect_call(
        &mut self,
        callee: &'a Expr,
        args: &'a [Expr],
        span: &Span,
        stmt: bool,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let Some(sig) = self.sig_of(callee) else {
            return self.fail_note(
                callee.span(),
                "this cannot be called, it is not a fn pointer",
                "call a fn by name, or a value of a `fn(..)` type: a parameter, a static, an element of a static array, or a `let` holding one",
            );
        };
        let text = Self::sig_text(&sig);
        if sig.ret.is_none() && !stmt {
            return self.fail(span, format!("`{text}` has no result type, so its result cannot be used as a value"));
        }
        if sig.params.len() != args.len() {
            return self.fail(
                span,
                format!("`{text}` takes {} argument(s), {} given", sig.params.len(), args.len()),
            );
        }
        for (a, p) in args.iter().zip(&sig.params) {
            if let Some(ps) = &p.sig {
                self.check_fn_value(ps, a);
            }
            self.load_value(a, out)?;
            self.push_d0(out);
        }
        self.load_value(callee, out)?;
        out.push("callreg $d0".into());
        let n = args.len() as u32;
        if n > 0 {
            out.push(format!("add $sp, {}", n * 4));
            self.pushed -= n;
        }
        Ok(())
    }

    fn call_inner(
        &mut self,
        callee: &'a Expr,
        args: &'a [Expr],
        span: &Span,
        stmt: bool,
        out: &mut Vec<String>,
    ) -> Res<()> {
        if self.is_indirect(callee) {
            return self.indirect_call(callee, args, span, stmt, out);
        }
        let Expr::Name(name) = callee else {
            return self.fail_note(
                callee.span(),
                "this cannot be called, it is not a fn pointer",
                "call a fn by name, or a value of a `fn(..)` type: a parameter, a static, an element of a static array, or a `let` holding one",
            );
        };
        let Some(decl) = self.decls.get(name.name.as_str()).copied() else {
            return self.unknown_fn(name);
        };
        if decl.errored {
            return Err(Abort);
        }
        let f = match &decl.kind {
            DeclKind::Fn(f) if f.nude.is_some() || f.thin.is_some() => {
                let kind = if f.nude.is_some() { "nude" } else { "thin" };
                return self.fail(
                    span,
                    format!(
                        "{kind} fn `{0}` cannot be used as an expression, it has no calling convention for a value; only a plain fn with a return type can",
                        name.name
                    ),
                );
            }
            DeclKind::Fn(f) => f,
            DeclKind::Asm(_) => {
                return self.fail(
                    span,
                    format!("`{0}` is an asm function, invoke it as `{0}!`", name.name),
                );
            }
            _ => return self.fail(&name.span, format!("`{}` is not a fn", name.name)),
        };
        if f.ret.is_none() && !stmt {
            return self.fail(
                span,
                format!(
                    "fn `{}` has no return type, so its result cannot be used as a value",
                    name.name
                ),
            );
        }
        if f.params.len() != args.len() {
            return self.fail(
                span,
                format!(
                    "`{}` takes {} argument(s), {} given",
                    name.name,
                    f.params.len(),
                    args.len()
                ),
            );
        }
        let mut n = args.len() as u32;
        // a struct result is built in a space of this frame, whose address is
        // passed first
        if let Some(rt) = f.ret.as_ref().and_then(|t| self.agg_decl_ty(t)) {
            let size = self.agg_size(&rt, span)?;
            let r = self.alloc_frame(size / 4, span, &format!("the `{rt}` result of `{}`", name.name))?;
            self.frame_addr("$d0", r, out);
            self.push_d0(out);
            n += 1;
        }
        for (a, p) in args.iter().zip(&f.params) {
            let Some(pt) = p.ty.as_ref().and_then(|t| self.agg_decl_ty(t)) else {
                if let Some(ps) = p.ty.as_ref().and_then(|t| t.sig.as_ref()) {
                    self.check_fn_value(ps, a);
                }
                self.load_value(a, out)?;
                self.push_d0(out);
                continue;
            };
            // by value: the callee gets the address of a copy of its own
            match self.agg_ty(a) {
                Some(t) if t == pt => {}
                Some(t) => {
                    return self.fail(
                        a.span(),
                        format!("argument `{}` of `{}` is a `{pt}`, found a `{t}`", p.name.name, name.name),
                    );
                }
                None => {
                    return self.fail(
                        a.span(),
                        format!("argument `{}` of `{}` is a `{pt}`, it needs a struct value", p.name.name, name.name),
                    );
                }
            }
            self.agg_addr(a, out)?;
            // a call or a literal already built a fresh struct
            if !matches!(a, Expr::Call { .. } | Expr::Literal { .. }) {
                let size = self.agg_size(&pt, a.span())?;
                let r = self.alloc_frame(size / 4, a.span(), &format!("a copy of the `{pt}` argument `{}`", p.name.name))?;
                self.frame_addr("$d1", r, out);
                self.copy_words(size / 4, out);
                self.frame_addr("$d0", r, out);
            }
            self.push_d0(out);
        }
        out.push(format!("call {}", name.name));
        if n > 0 {
            out.push(format!("add $sp, {}", n * 4));
            self.pushed -= n;
        }
        Ok(())
    }

    /// call the asm function `name`, expanding it into `out`
    fn call(
        &mut self,
        name: &Ident,
        args: &'a [Expr],
        call_span: &Span,
        scope: &Scope,
        out: &mut Vec<String>,
    ) -> Res<()> {
        // `TEXT_START!` and friends: load a section boundary into `$d0`
        if let Some(label) = section_label(&name.name)
            && !self.decls.contains_key(name.name.as_str())
        {
            if !args.is_empty() {
                return self.fail(call_span, format!("`{}!` takes no arguments", name.name));
            }
            let d0 = (Value::Reg("d0".into()), call_span.clone());
            let a = (Value::Addr(label.into(), 0), call_span.clone());
            return self.emit("movimm32", vec![d0, a], call_span, out);
        }
        let Some(decl) = self.decls.get(name.name.as_str()).copied() else {
            return self.unknown_fn(name);
        };
        if decl.errored {
            return Err(Abort);
        }
        let asm = match &decl.kind {
            DeclKind::Asm(a) => a,
            DeclKind::Fn(f) if f.thin.is_some() && (!f.params.is_empty() || f.ret.is_some()) => {
                return self.fail_note(
                    call_span,
                    format!("thin fn `{}` has parameters or a return type, it cannot be called", name.name),
                    "a thin fn has no frame, so it can only be called when it takes nothing and returns nothing",
                );
            }
            DeclKind::Fn(f) if f.nude.is_some() => {
                return self.fail_note(
                    call_span,
                    format!("nude fn `{}` cannot be called", name.name),
                    "a nude fn has no frame and no calling convention, it is an entry point or handler; make it a plain or `thin` fn to call it",
                );
            }
            DeclKind::Fn(f) if f.thin.is_some() || f.nude.is_none() => {
                if !args.is_empty() {
                    return self.fail(
                        call_span,
                        format!("{}fn `{}` takes no arguments", if f.thin.is_some() { "thin " } else { "" }, name.name),
                    );
                }
                return self.emit(
                    "call",
                    vec![(Value::Addr(name.name.clone(), 0), call_span.clone())],
                    call_span,
                    out,
                );
            }
            DeclKind::Fn(_) => {
                return self.fail(
                    call_span,
                    format!(
                        "cannot call fn `{}` yet, only asm functions can be called",
                        name.name
                    ),
                );
            }
            DeclKind::Const(_) | DeclKind::Static(_) | DeclKind::Union(_) | DeclKind::Struct(_) => {
                return self.fail(
                    &name.span,
                    format!("`{}` is not an asm function", name.name),
                );
            }
        };
        if asm.params.len() != args.len() {
            return self.fail(
                call_span,
                format!(
                    "`{}` takes {} argument(s), {} given",
                    name.name,
                    asm.params.len(),
                    args.len()
                ),
            );
        }
        if self.stack.len() >= MAX_DEPTH {
            return self.fail(call_span, "asm expansion is too deep, is it recursive?");
        }

        let mut inner = Scope::new();
        for (p, a) in asm.params.iter().zip(args) {
            let v = self.eval(a, scope)?;
            if let Some(ty) = &p.ty
                && !self.has_type(&v, ty)?
            {
                return self.fail(
                    &a.span().clone(),
                    format!(
                        "argument `{}` of `{}` expects {}, found {}",
                        p.name.name,
                        name.name,
                        ty.name.name,
                        v.type_name()
                    ),
                );
            }
            inner.insert(p.name.name.clone(), v);
        }

        self.stack.push((name.name.clone(), call_span.clone()));
        let r = self.asm_block(&asm.body, &inner, out);
        self.stack.pop();
        r
    }

    // ---- asm bodies ----

    fn asm_block(&mut self, b: &'a AsmBlock, scope: &Scope, out: &mut Vec<String>) -> Res<()> {
        for s in &b.stmts {
            self.asm_stmt(s, scope, out)?;
        }
        Ok(())
    }

    fn asm_stmt(&mut self, s: &'a AsmStmt, scope: &Scope, out: &mut Vec<String>) -> Res<()> {
        match s {
            AsmStmt::Block(b) => self.asm_block(b, scope, out),
            AsmStmt::If(i) => match self.select(i, scope)? {
                Some(b) => self.asm_block(b, scope, out),
                None => Ok(()),
            },
            AsmStmt::Report { args, span } => {
                // the last argument is the message, anything before is context
                let mut vals = Vec::new();
                for a in args {
                    vals.push(self.eval(a, scope)?);
                }
                let Some(Value::Str(msg)) = vals.pop() else {
                    return self.fail(
                        span,
                        "the last argument of `report` must be a message string",
                    );
                };
                let mut d = Diagnostic::new().title(msg).highlight(span);
                if !vals.is_empty() {
                    let ctx: Vec<_> = vals.iter().map(|v| v.to_string()).collect();
                    d = d.note(format!("value: {}", ctx.join(" ")));
                }
                if let Some((name, call)) = self.stack.first() {
                    d = d
                        .highlight(call)
                        .note(format!("in the expansion of `{name}`"));
                }
                self.diags.push(d);
                Err(Abort) // never returns
            }
            AsmStmt::Assign { dst, value, span } => {
                let d = self.eval(dst, scope)?;
                if !matches!(d, Value::Reg(_)) {
                    let found = d.type_name();
                    return self.fail(
                        &dst.span().clone(),
                        format!("can only assign to a register, found {found}"),
                    );
                }
                let v = self.eval(value, scope)?;
                if let Value::Reg(_) = v {
                    return self.fail(
                        span,
                        format!(
                            "register to register assignment is not supported, use `mov {d}, {v}`"
                        ),
                    );
                }
                let name = match v {
                    Value::Int(_) | Value::Addr(..) | Value::Link(_) => "movimm32",
                    _ => "mov32",
                };
                let vals = vec![(d, dst.span().clone()), (v, value.span().clone())];
                self.emit(name, vals, span, out)
            }
            AsmStmt::Macro(m) => self.call(&m.name, &m.args, &m.span, scope, out),
            AsmStmt::Insn {
                mnemonic,
                operands,
                span,
            } => self.insn(mnemonic, operands, span, scope, out),
        }
    }

    /// pick the branch of an `if` chain at compile time
    fn select<B>(&mut self, i: &'a If<B>, scope: &Scope) -> Res<Option<&'a B>> {
        let c = self.eval(&i.cond, scope)?;
        if self.truthy(&c, i.cond.span())? {
            return Ok(Some(&i.then));
        }
        match &i.otherwise {
            Some(Else::If(n)) => self.select(n, scope),
            Some(Else::Block(b)) => Ok(Some(b)),
            None => Ok(None),
        }
    }

    fn insn(
        &mut self,
        mnemonic: &Ident,
        operands: &[Expr],
        span: &Span,
        scope: &Scope,
        out: &mut Vec<String>,
    ) -> Res<()> {
        // a few mnemonics are shorthands for the sized instructions
        let name = match mnemonic.name.as_str() {
            // `mov` picks the register or immediate form from its source
            "mov" if operands.len() == 2 => match self.eval(&operands[1], scope)? {
                Value::Int(_) | Value::Addr(..) | Value::Link(_) => "movimm32",
                _ => "mov32",
            },
            // `add` picks the 6-bit form for a small literal; addresses are
            // only known after layout, so they always take the 32-bit form
            "add" if operands.len() == 2 => match self.eval(&operands[1], scope)? {
                Value::Int(0..=63) => "addimm6",
                Value::Int(_) | Value::Addr(..) | Value::Link(_) => "addimm32",
                _ => "add32",
            },
            // `sub` is the same as `add`
            "sub" if operands.len() == 2 => match self.eval(&operands[1], scope)? {
                Value::Int(0..=63) => "subimm6",
                Value::Int(_) | Value::Addr(..) | Value::Link(_) => "subimm32",
                _ => "sub32",
            },
            // the compares pick the register or 32-bit immediate form
            n @ ("eq" | "ne" | "lt" | "le") if operands.len() == 2 => {
                let imm = matches!(
                    self.eval(&operands[1], scope)?,
                    Value::Int(_) | Value::Addr(..) | Value::Link(_)
                );
                match (n, imm) {
                    ("eq", false) => "eq32",
                    ("eq", true) => "eqimm32",
                    ("ne", false) => "ne32",
                    ("ne", true) => "neimm32",
                    ("lt", false) => "lt32",
                    ("lt", true) => "ltimm32",
                    (_, false) => "le32",
                    (_, true) => "leimm32",
                }
            }
            "load" => "load32",
            "store" => "store32",
            n => n,
        };
        if !INSTRUCTIONS.iter().any(|i| i.mnemonic == name) {
            return self.fail(
                &mnemonic.span,
                format!("unknown instruction `{}`", mnemonic.name),
            );
        }
        let mut vals = Vec::new();
        for e in operands {
            vals.push((self.eval(e, scope)?, e.span().clone()));
        }
        self.emit(name, vals, span, out)
    }

    /// check the operands against the instruction `name` and print it
    fn emit(
        &mut self,
        name: &str,
        vals: Vec<(Value, Span)>,
        span: &Span,
        out: &mut Vec<String>,
    ) -> Res<()> {
        let info = INSTRUCTIONS.iter().find(|i| i.mnemonic == name).unwrap();
        if info.operands.len() != vals.len() {
            return self.fail(
                span,
                format!(
                    "`{}` takes {} operand(s), {} given",
                    info.mnemonic,
                    info.operands.len(),
                    vals.len()
                ),
            );
        }
        let mut text = info.mnemonic.to_string();
        for (n, (want, (v, vspan))) in info.operands.iter().zip(&vals).enumerate() {
            let ok = matches!(
                (want, v),
                (OperandType::Register, Value::Reg(_) | Value::Mem(_))
                    | (OperandType::ControlRegister, Value::Ctl(_))
                    | (
                        OperandType::Immediate | OperandType::Address,
                        Value::Int(_) | Value::Addr(..) | Value::Link(_)
                    )
            );
            if !ok {
                let want = match want {
                    OperandType::Register => "a register",
                    OperandType::ControlRegister => "a control register",
                    _ => "an int",
                };
                return self.fail(
                    vspan,
                    format!(
                        "operand {} of `{}` must be {want}, found {}",
                        n + 1,
                        info.mnemonic,
                        v.type_name()
                    ),
                );
            }
            text.push_str(if n == 0 { " " } else { ", " });
            text.push_str(&v.to_string());
        }
        out.push(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Error text for an unknown `.name` after `owner`. `ok` lists the choices,
/// compile-time properties spelled with their `$`.
fn no_such(got: &str, owner: &str, ok: &[&str]) -> String {
    if !got.starts_with('$') && ok.contains(&format!("${got}").as_str()) {
        return format!(
            "`{got}` is not a field of {owner}\nhelp: compile-time properties start with `$`: use `.${got}`"
        );
    }
    let mut msg = format!(
        "no field or property `{got}` on {owner}; available: {}",
        ok.join(", ")
    );
    if ["sizeof", "len", "length", "bytes"].contains(&got.trim_start_matches('$'))
        && ok.contains(&"$size")
    {
        msg.push_str("\nhelp: did you mean `$size` (in bytes)?");
    } else if let Some(c) = ok.iter().find(|c| {
        got.len() >= 2 && (c.starts_with(got) || got.starts_with(**c)) || edit_distance(got, c) <= 2
    }) {
        msg.push_str(&format!("\nhelp: did you mean `{c}`?"));
    }
    msg
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + (ca != *cb) as usize).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// the span of the last field of a `a.b.c` place
fn path_last_span(e: &Expr) -> &Span {
    match e {
        Expr::Field { span, .. } => span,
        _ => e.span(),
    }
}
