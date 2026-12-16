//! Assembler: ash assembly text -> a loadable [`Binary`].
//!
//! ```text
//! _entry:                  ; labels end with `:`
//!     movimm32 $d0, 0x10   ; `;` or `//` start a comment
//!     mov32 $d1, $d0
//!     movimm32 $d2, counter ; a label as an immediate is its absolute address
//!     syscall
//!
//! .data
//!     .align 4
//! counter:
//!     .word 7
//!
//! .bss
//! buffer:
//!     .zero 64
//! ```
//!
//! Operands are `$reg`, integers (`-1`, `0x10`, `0b101`, `0o7`, with `_`
//! separators), labels, `label + n` / `label - n`, and parenthesised
//! expressions. `[$reg]` is accepted as `$reg`.
//!
//! # Expressions
//!
//! A non-register operand that starts with `(` is an expression over integers
//! and labels, e.g. `movimm32 $d0, (PAGE_TABLE >> 12)` or
//! `.word (__end - __start) >> 2` (the whole operand is parenthesised only if
//! it starts with `(`; `(a) >> 2` is fine, `a >> 2` is not).
//!
//! ```text
//! expr := unary (binop unary)*       binary, loosest to tightest (as in C):
//!         |   ^   &   << >>   + -   * / %
//! unary := '-' unary | '~' unary | '(' expr ')' | integer | label
//! ```
//!
//! Labels are absolute addresses (any section). Arithmetic is exact in `i128`
//! (no wrapping); the final value must fit the operand like any other
//! immediate. Division or modulo by zero and shifts by 32 or more (or by a
//! negative amount) are errors. An expression operand is sized like a label
//! (a 32-bit immediate), so sizing never depends on label values. The old plain
//! forms `label`, `label + 4`, `label - 4` are unchanged.
//!
//! # Sections and directives
//!
//! Code goes in `.text` (the default), initialized data in `.data` and
//! zero-initialized data in `.bss`. They become the binary's `.text` (`r-x`),
//! `.data` (`rw-`) and `.bss` (`rw-`, nothing stored in the file) sections.
//!
//! | directive         | meaning                                           |
//! | ----------------- | ------------------------------------------------- |
//! | `.text .data .bss`| switch section                                    |
//! | `.align n`        | pad with zeros to a multiple of `n` bytes         |
//! | `.zero n`         | `n` zero bytes (the only data allowed in `.bss`)  |
//! | `.byte a, b, ...` | 8-bit values                                      |
//! | `.half a, b, ...` | 16-bit little-endian values                       |
//! | `.word a, b, ...` | 32-bit little-endian values; labels allowed       |
//!
//! # Layout symbols
//!
//! The assembler defines these names itself, once the sections are laid out.
//! They are absolute addresses, always defined (an empty `.data` or `.bss` is
//! dropped from the binary but still gets `start == end` at its place in the
//! layout) and usable wherever a label value is: operands, `label + n`,
//! expressions and `.word`.
//!
//! | symbol                      | value                                      |
//! | --------------------------- | ------------------------------------------ |
//! | `__text_start`, `__text_end`| start of `.text`, end of its bytes         |
//! | `__data_start`, `__data_end`| start of `.data`, end of its bytes         |
//! | `__bss_start`, `__bss_end`  | start of `.bss`, end of its memory         |
//! | `__image_end`               | end of the whole image, rounded up to a page |
//!
//! They depend on the final layout, so they cannot size anything (`.zero`,
//! `.align`), and user code may not define a label with one of these names.
//!
//! Errors never stop the run: every problem is collected as a [`Diagnostic`].

use std::collections::HashMap;
use std::rc::Rc;

use chisel::{Diagnostic, Location, Source, Span};

use crate::binary::{Binary, CODEBASE, Perm};
use crate::instructions::InstructionData;
use crate::{BuildError, ControlRegister, DataRegister, INSTRUCTIONS, InstructionInfo, Operand};

/// Assemble to flat code (the `.text` section only), labels measured from
/// address 0.
pub fn assemble(source: Rc<Source>) -> Result<Vec<u8>, Vec<Diagnostic>> {
    assemble_at(source, 0).map(|(bytes, _)| bytes)
}

/// Assemble into a loadable [`Binary`] at [`CODEBASE`], with labels as
/// absolute addresses. Execution starts at the `_entry` label, or at the
/// first instruction if there is none.
pub fn assemble_binary(source: Rc<Source>) -> Result<Binary, Vec<Diagnostic>> {
    let Assembled { mut binary, labels } = assemble_sections(source, CODEBASE)?;
    if let Some(&entry) = labels.get(ENTRY_LABEL) {
        binary.entry = entry;
    }
    binary
        .validate()
        .map_err(|e| vec![Diagnostic::new().title(e.to_string())])?;
    Ok(binary)
}

/// label name -> absolute address
pub type Labels = HashMap<String, u32>;

pub const ENTRY_LABEL: &str = "_entry";

/// Assemble with the program loaded at `origin`; returns the `.text` bytes and
/// all label addresses.
pub fn assemble_at(source: Rc<Source>, origin: u32) -> Result<(Vec<u8>, Labels), Vec<Diagnostic>> {
    let Assembled { binary, labels } = assemble_sections(source, origin)?;
    let text = binary.sections.into_iter().next().map(|s| s.data);
    Ok((text.unwrap_or_default(), labels))
}

pub struct Assembled {
    /// `.text` first (always present), then `.data` and `.bss` if non-empty.
    /// Not validated: the entry is the codebase.
    pub binary: Binary,
    pub labels: Labels,
}

/// the sections the assembler can emit, in layout order
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sec {
    Text = 0,
    Data = 1,
    Bss = 2,
}

impl Sec {
    const ALL: [Sec; 3] = [Sec::Text, Sec::Data, Sec::Bss];

    fn name(self) -> &'static str {
        [".text", ".data", ".bss"][self as usize]
    }

    fn perm(self) -> Perm {
        if self == Sec::Text {
            Perm::RX
        } else {
            Perm::RW
        }
    }
}

fn align_up(n: u32, to: u32) -> u32 {
    n.div_ceil(to) * to
}

/// names the assembler defines itself after laying out the sections
pub const LAYOUT_SYMBOLS: [&str; 7] = [
    "__text_start",
    "__text_end",
    "__data_start",
    "__data_end",
    "__bss_start",
    "__bss_end",
    "__image_end",
];

fn is_layout_symbol(name: &str) -> bool {
    LAYOUT_SYMBOLS.contains(&name)
}

pub fn assemble_sections(source: Rc<Source>, codebase: u32) -> Result<Assembled, Vec<Diagnostic>> {
    let mut a = Assembler {
        source,
        diags: Vec::new(),
    };
    let lines = a.parse();

    // pass 1: validate everything, measure sections, record label offsets
    let mut labels: HashMap<String, (Sec, u32, Span)> = HashMap::new();
    let mut cur = Sec::Text;
    let mut off = [0u32; 3];
    for l in &lines {
        for (name, span) in &l.labels {
            if is_layout_symbol(name) {
                a.error(span, format!("`{name}` is reserved for the assembler"));
                continue;
            }
            let at = (cur, off[cur as usize], span.clone());
            if labels.insert(name.clone(), at).is_some() {
                a.error(span, format!("label `{name}` is already defined"));
            }
        }
        match &l.item {
            None => {}
            Some(Item::Insn(insn)) => {
                if cur != Sec::Text {
                    a.error(&insn.span, "instructions must be in `.text`");
                } else if let Some(data) = a.build(insn, None) {
                    off[0] += data.size() * 2;
                }
            }
            Some(Item::Dir(d)) => a.measure(d, &mut cur, &mut off),
        }
    }
    if !a.diags.is_empty() {
        return Err(a.diags);
    }

    // lay the sections out (page aligned) to learn their bases
    let mut binary = Binary::new(codebase);
    for sec in Sec::ALL {
        binary.add_section(sec.name(), sec.perm(), Vec::new(), off[sec as usize]);
    }
    let base = |sec: Sec| codebase + binary.sections[sec as usize].base;
    let mut map: Labels = labels
        .into_iter()
        .map(|(k, (sec, o, _))| (k, base(sec) + o))
        .collect();
    // layout symbols, from the offsets before empty sections are dropped
    let end = |sec: Sec| base(sec) + off[sec as usize];
    let image_end = align_up(end(Sec::Bss), 4096);
    for (name, value) in LAYOUT_SYMBOLS.into_iter().zip([
        base(Sec::Text),
        end(Sec::Text),
        base(Sec::Data),
        end(Sec::Data),
        base(Sec::Bss),
        end(Sec::Bss),
        image_end,
    ]) {
        map.insert(name.to_string(), value);
    }

    // pass 2: resolve labels and emit bytes
    let mut bytes: [Vec<u8>; 3] = Default::default();
    let mut cur = Sec::Text;
    for l in &lines {
        match &l.item {
            None => {}
            Some(Item::Insn(insn)) => {
                if let Some(data) = a.build(insn, Some(&map)) {
                    data.encode(&mut bytes[0]).unwrap_or_else(|e| match e {});
                }
            }
            Some(Item::Dir(d)) => a.emit(d, &mut cur, &mut bytes, &map),
        }
    }
    if !a.diags.is_empty() {
        return Err(a.diags);
    }

    for sec in Sec::ALL {
        let s = &mut binary.sections[sec as usize];
        s.data = std::mem::take(&mut bytes[sec as usize]);
        debug_assert!(sec == Sec::Bss || s.data.len() as u32 == s.memsize);
    }
    // empty `.data` / `.bss` have nothing to load
    binary
        .sections
        .retain(|s| s.name == ".text" || s.memsize > 0);
    Ok(Assembled {
        binary,
        labels: map,
    })
}

enum Arg {
    Reg(DataRegister),
    Ctl(ControlRegister),
    Int(i128),
    /// a label plus a constant byte offset
    Label(String, i128),
    /// a parenthesised expression over integers and labels
    Expr(Ex),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    And,
    Or,
    Xor,
    Neg,
    Not,
}

enum Ex {
    Int(i128),
    Label(String),
    Un(Op, Box<Ex>),
    Bin(Op, Box<Ex>, Box<Ex>),
}

impl Ex {
    /// evaluate with labels from `map` (`None`: sizing pass, labels are 0 and
    /// errors are not reported)
    fn eval(&self, map: Option<&Labels>) -> Result<i128, String> {
        Ok(match self {
            Ex::Int(v) => *v,
            Ex::Label(name) => match map {
                None => 0,
                Some(m) => match m.get(name) {
                    Some(a) => *a as i128,
                    None => return Err(format!("undefined label `{name}`")),
                },
            },
            Ex::Un(op, e) => {
                let v = e.eval(map)?;
                if *op == Op::Neg { -v } else { !v }
            }
            Ex::Bin(op, a, b) => {
                let (a, b) = (a.eval(map)?, b.eval(map)?);
                match op {
                    Op::Add => a.checked_add(b),
                    Op::Sub => a.checked_sub(b),
                    Op::Mul => a.checked_mul(b),
                    Op::Div | Op::Rem if b == 0 && map.is_none() => Some(0),
                    Op::Div | Op::Rem if b == 0 => {
                        return Err("division by zero in an expression".into());
                    }
                    Op::Div => a.checked_div(b),
                    Op::Rem => a.checked_rem(b),
                    Op::Shl | Op::Shr => {
                        if !(0..32).contains(&b) {
                            if map.is_none() {
                                return Ok(0);
                            }
                            return Err(format!("shift by {b} is out of range (0..32)"));
                        }
                        if *op == Op::Shl { a.checked_shl(b as u32) } else { Some(a >> b) }
                    }
                    Op::And => Some(a & b),
                    Op::Or => Some(a | b),
                    Op::Xor => Some(a ^ b),
                    Op::Neg | Op::Not => unreachable!(),
                }
                .ok_or("arithmetic overflow in an expression")?
            }
        })
    }
}

impl Ex {
    /// the first layout symbol the expression mentions
    fn layout_symbol(&self) -> Option<&str> {
        match self {
            Ex::Int(_) => None,
            Ex::Label(n) => is_layout_symbol(n).then_some(n.as_str()),
            Ex::Un(_, e) => e.layout_symbol(),
            Ex::Bin(_, a, b) => a.layout_symbol().or_else(|| b.layout_symbol()),
        }
    }
}

/// parser for the parenthesised expression operand
struct ExParser<'a> {
    t: &'a [char],
    i: usize,
}

impl ExParser<'_> {
    fn ws(&mut self) {
        while self.t.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    fn binop(&mut self, level: usize) -> Option<Op> {
        const LEVELS: [&[(&str, Op)]; 6] = [
            &[("|", Op::Or)],
            &[("^", Op::Xor)],
            &[("&", Op::And)],
            &[("<<", Op::Shl), (">>", Op::Shr)],
            &[("+", Op::Add), ("-", Op::Sub)],
            &[("*", Op::Mul), ("/", Op::Div), ("%", Op::Rem)],
        ];
        self.ws();
        for (text, op) in LEVELS[level] {
            let n = text.len();
            if self.t.len() >= self.i + n && self.t[self.i..self.i + n].iter().copied().eq(text.chars()) {
                self.i += n;
                return Some(*op);
            }
        }
        None
    }

    fn expr(&mut self, level: usize) -> Result<Ex, String> {
        if level == 6 {
            return self.unary();
        }
        let mut lhs = self.expr(level + 1)?;
        while let Some(op) = self.binop(level) {
            let rhs = self.expr(level + 1)?;
            lhs = Ex::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Ex, String> {
        self.ws();
        let Some(&c) = self.t.get(self.i) else {
            return Err("expected an operand".into());
        };
        if c == '-' || c == '~' {
            self.i += 1;
            let e = self.unary()?;
            return Ok(Ex::Un(if c == '-' { Op::Neg } else { Op::Not }, Box::new(e)));
        }
        if c == '(' {
            self.i += 1;
            let e = self.expr(0)?;
            self.ws();
            if self.t.get(self.i) != Some(&')') {
                return Err("expected `)`".into());
            }
            self.i += 1;
            return Ok(e);
        }
        let start = self.i;
        if c.is_ascii_digit() {
            while self.t.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
                self.i += 1;
            }
            let w: String = self.t[start..self.i].iter().collect();
            let (radix, body) = match w.get(..2) {
                Some("0x") => (16, &w[2..]),
                Some("0b") => (2, &w[2..]),
                Some("0o") => (8, &w[2..]),
                _ => (10, &w[..]),
            };
            let clean: String = body.chars().filter(|&c| c != '_').collect();
            return i128::from_str_radix(&clean, radix)
                .map(Ex::Int)
                .map_err(|_| format!("invalid integer `{w}`"));
        }
        if is_ident_start(c) {
            while self.t.get(self.i).is_some_and(|c| is_ident_char(*c)) {
                self.i += 1;
            }
            return Ok(Ex::Label(self.t[start..self.i].iter().collect()));
        }
        Err(format!("unexpected character {c:?} in an expression"))
    }
}

struct ArgTok {
    arg: Arg,
    span: Span,
}

struct Insn {
    info: &'static InstructionInfo,
    args: Vec<ArgTok>,
    span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirKind {
    Section(Sec),
    Align,
    Zero,
    Byte,
    Half,
    Word,
}

struct Dir {
    kind: DirKind,
    args: Vec<ArgTok>,
    span: Span,
}

enum Item {
    Insn(Insn),
    Dir(Dir),
}

#[derive(Default)]
struct Line {
    labels: Vec<(String, Span)>,
    item: Option<Item>,
}

struct Assembler {
    source: Rc<Source>,
    diags: Vec<Diagnostic>,
}

/// Pick the real mnemonic for a pseudo-instruction.
///
/// `add $r, imm` is `addimm6` when `imm` is a literal that fits in 6 bits and
/// `addimm32` otherwise. Labels always take `addimm32`: their value is unknown
/// while sizing, so the size must not depend on it.
fn alias<'a>(word: &'a str, args: &[ArgTok]) -> &'a str {
    if !word.eq_ignore_ascii_case("add") {
        return word;
    }
    match args {
        [
            _,
            ArgTok {
                arg: Arg::Int(0..=63),
                ..
            },
        ] => "addimm6",
        [
            _,
            ArgTok {
                arg: Arg::Int(_) | Arg::Label(..) | Arg::Expr(_),
                ..
            },
        ] => "addimm32",
        _ => word,
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '.'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

impl Assembler {
    fn error(&mut self, span: &Span, title: impl Into<String>) {
        self.diags
            .push(Diagnostic::new().title(title).highlight(span));
    }

    // ---- parsing ----

    fn parse(&mut self) -> Vec<Line> {
        let chars: Vec<char> = self.source.chars().to_vec();
        let mut out = Vec::new();
        let (mut start, mut line_no) = (0usize, 1usize);
        while start <= chars.len() {
            let end = chars[start..]
                .iter()
                .position(|&c| c == '\n')
                .map_or(chars.len(), |p| start + p);
            let text = &chars[start..end];
            let origin = Location::new(start, line_no, 1);
            let line = self.parse_line(text, origin);
            if !line.labels.is_empty() || line.item.is_some() {
                out.push(line);
            }
            start = end + 1;
            line_no += 1;
        }
        out
    }

    fn span(&self, origin: Location, a: usize, b: usize) -> Span {
        let at = |off: usize| Location::new(origin.index + off, origin.line, origin.column + off);
        Span::new(self.source.clone(), at(a), at(b))
    }

    fn parse_line(&mut self, text: &[char], origin: Location) -> Line {
        // strip comments
        let mut len = text.len();
        for i in 0..text.len() {
            if text[i] == ';' || (text[i] == '/' && text.get(i + 1) == Some(&'/')) {
                len = i;
                break;
            }
        }
        let text = &text[..len];
        let mut line = Line::default();
        let mut i = 0;
        let skip_ws = |i: &mut usize| {
            while *i < text.len() && text[*i].is_whitespace() {
                *i += 1;
            }
        };

        loop {
            skip_ws(&mut i);
            if i >= text.len() {
                return line;
            }
            if !is_ident_start(text[i]) {
                let span = self.span(origin, i, i + 1);
                self.error(&span, format!("unexpected character {:?}", text[i]));
                return line;
            }
            let word_start = i;
            while i < text.len() && is_ident_char(text[i]) {
                i += 1;
            }
            let word: String = text[word_start..i].iter().collect();
            let word_span = self.span(origin, word_start, i);

            let mut j = i;
            skip_ws(&mut j);
            if text.get(j) == Some(&':') {
                line.labels.push((word, word_span));
                i = j + 1;
                continue;
            }

            if word.starts_with('.') {
                let kind = match word.to_ascii_lowercase().as_str() {
                    ".text" => DirKind::Section(Sec::Text),
                    ".data" => DirKind::Section(Sec::Data),
                    ".bss" => DirKind::Section(Sec::Bss),
                    ".align" => DirKind::Align,
                    ".zero" => DirKind::Zero,
                    ".byte" => DirKind::Byte,
                    ".half" => DirKind::Half,
                    ".word" => DirKind::Word,
                    _ => {
                        self.error(&word_span, format!("unknown directive `{word}`"));
                        return line;
                    }
                };
                if let Some(args) = self.parse_args(text, i, origin) {
                    let end = text
                        .iter()
                        .rposition(|c| !c.is_whitespace())
                        .map_or(i, |p| p + 1);
                    line.item = Some(Item::Dir(Dir {
                        kind,
                        args,
                        span: self.span(origin, word_start, end.max(i)),
                    }));
                }
                return line;
            }

            // an instruction, the rest of the line is its operands
            // a bad operand was already reported, skip the instruction
            let Some(args) = self.parse_args(text, i, origin) else {
                return line;
            };
            let mnemonic = alias(&word, &args);
            let Some(info) = INSTRUCTIONS
                .iter()
                .find(|n| n.mnemonic.eq_ignore_ascii_case(mnemonic))
            else {
                self.error(&word_span, format!("unknown instruction `{word}`"));
                return line;
            };
            {
                let end = text
                    .iter()
                    .rposition(|c| !c.is_whitespace())
                    .map_or(i, |p| p + 1);
                line.item = Some(Item::Insn(Insn {
                    info,
                    args,
                    span: self.span(origin, word_start, end.max(i)),
                }));
            }
            return line;
        }
    }

    /// comma separated operands in `text[from..]`
    fn parse_args(&mut self, text: &[char], from: usize, origin: Location) -> Option<Vec<ArgTok>> {
        let mut args = Vec::new();
        let mut piece_start = from;
        let mut ok = true;
        let mut pieces = Vec::new();
        for i in from..=text.len() {
            if i == text.len() || text[i] == ',' {
                pieces.push((piece_start, i));
                piece_start = i + 1;
            }
        }
        // no operands at all
        if pieces.len() == 1
            && text[pieces[0].0..pieces[0].1]
                .iter()
                .all(|c| c.is_whitespace())
        {
            return Some(args);
        }
        for (a, b) in pieces {
            let (mut a, mut b) = (a, b);
            while a < b && text[a].is_whitespace() {
                a += 1;
            }
            while b > a && text[b - 1].is_whitespace() {
                b -= 1;
            }
            let span = self.span(origin, a, b.max(a + 1).min(text.len().max(a + 1)));
            let mut piece: String = text[a..b].iter().collect();
            if piece.starts_with('[') && piece.ends_with(']') {
                piece = piece[1..piece.len() - 1].trim().to_string();
            }
            match self.parse_arg(&piece, &span) {
                Some(arg) => args.push(ArgTok { arg, span }),
                None => ok = false,
            }
        }
        ok.then_some(args)
    }

    fn parse_arg(&mut self, s: &str, span: &Span) -> Option<Arg> {
        if s.is_empty() {
            self.error(span, "expected an operand");
            return None;
        }
        if let Some(name) = s.strip_prefix('$') {
            let lower = name.to_lowercase();
            if let Some(r) = DataRegister::from_name(&lower) {
                return Some(Arg::Reg(r));
            }
            if let Some(r) = ControlRegister::from_name(&lower) {
                return Some(Arg::Ctl(r));
            }
            self.error(span, format!("unknown register `{s}`"));
            return None;
        }
        if s.starts_with('(') {
            let t: Vec<char> = s.chars().collect();
            let mut p = ExParser { t: &t, i: 0 };
            let r = p.expr(0).and_then(|e| {
                p.ws();
                match t.get(p.i) {
                    None => Ok(e),
                    Some(c) => Err(format!("unexpected character {c:?} in an expression")),
                }
            });
            return match r {
                Ok(e) => Some(Arg::Expr(e)),
                Err(m) => {
                    self.error(span, m);
                    None
                }
            };
        }
        let (neg, digits) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        if digits.starts_with(|c: char| c.is_ascii_digit()) {
            let (radix, body) = match digits.get(..2) {
                Some("0x") => (16, &digits[2..]),
                Some("0b") => (2, &digits[2..]),
                Some("0o") => (8, &digits[2..]),
                _ => (10, digits),
            };
            let clean: String = body.chars().filter(|&c| c != '_').collect();
            return match i128::from_str_radix(&clean, radix) {
                Ok(v) => Some(Arg::Int(if neg { -v } else { v })),
                Err(_) => {
                    self.error(span, format!("invalid integer `{s}`"));
                    None
                }
            };
        }
        if s.chars().next().is_some_and(is_ident_start) && s.chars().all(is_ident_char) {
            return Some(Arg::Label(s.to_string(), 0));
        }
        // `label + N` / `label - N`
        if let Some(i) = s.find(['+', '-']) {
            let (name, rest) = (s[..i].trim(), s[i..].trim());
            if name.chars().next().is_some_and(is_ident_start) && name.chars().all(is_ident_char) {
                let sign = if rest.starts_with('-') { -1 } else { 1 };
                if let Some(Arg::Int(v)) = self.parse_arg(rest[1..].trim(), span) {
                    return Some(Arg::Label(name.to_string(), sign * v));
                }
                return None;
            }
        }
        self.error(span, format!("invalid operand `{s}`"));
        None
    }

    // ---- directives ----

    /// the integer arguments of a directive, reporting anything else
    fn int_args(&mut self, d: &Dir, allow_labels: bool) -> Option<()> {
        let mut ok = true;
        for a in &d.args {
            match &a.arg {
                Arg::Int(_) => {}
                Arg::Label(..) | Arg::Expr(_) if allow_labels => {}
                _ => {
                    self.error(&a.span, "expected an integer");
                    ok = false;
                }
            }
        }
        ok.then_some(())
    }

    /// width in bytes and value range of a data directive
    fn data_width(kind: DirKind) -> Option<(u32, i128, i128)> {
        match kind {
            DirKind::Byte => Some((1, -0x80, 0xFF)),
            DirKind::Half => Some((2, -0x8000, 0xFFFF)),
            DirKind::Word => Some((4, -0x8000_0000, 0xFFFF_FFFF)),
            _ => None,
        }
    }

    /// pass 1: advance the section offset for a directive
    fn measure(&mut self, d: &Dir, cur: &mut Sec, off: &mut [u32; 3]) {
        if let DirKind::Section(s) = d.kind {
            if !d.args.is_empty() {
                self.error(&d.span, "a section directive takes no operands");
            }
            *cur = s;
            return;
        }
        let o = &mut off[*cur as usize];
        match d.kind {
            DirKind::Align | DirKind::Zero => {
                let [arg] = d.args.as_slice() else {
                    self.error(&d.span, "expected exactly one operand");
                    return;
                };
                let Arg::Int(n) = arg.arg else {
                    let sym = match &arg.arg {
                        Arg::Label(n, _) if is_layout_symbol(n) => Some(n.as_str()),
                        Arg::Expr(e) => e.layout_symbol(),
                        _ => None,
                    };
                    if let Some(sym) = sym {
                        self.error(
                            &arg.span,
                            format!(
                                "the layout symbol `{sym}` depends on the final layout and cannot size a section"
                            ),
                        );
                        return;
                    }
                    self.error(&arg.span, "expected an integer");
                    return;
                };
                let max = if d.kind == DirKind::Align {
                    0x1000
                } else {
                    0x4000_0000
                };
                let min = if d.kind == DirKind::Align { 1 } else { 0 };
                if !(min..=max).contains(&n) {
                    self.error(&arg.span, format!("{n} is out of range here"));
                    return;
                }
                *o = if d.kind == DirKind::Align {
                    align_up(*o, n as u32)
                } else {
                    *o + n as u32
                };
            }
            kind => {
                let (width, lo, hi) = Self::data_width(kind).unwrap();
                if *cur == Sec::Bss {
                    self.error(&d.span, "`.bss` holds no initial data, use `.zero`");
                    return;
                }
                if d.args.is_empty() {
                    self.error(&d.span, "expected at least one value");
                    return;
                }
                if self.int_args(d, kind == DirKind::Word).is_none() {
                    return;
                }
                for a in &d.args {
                    if let Arg::Int(v) = a.arg
                        && !(lo..=hi).contains(&v)
                    {
                        self.error(&a.span, format!("{v} does not fit in {} byte(s)", width));
                    }
                }
                *o += width * d.args.len() as u32;
            }
        }
    }

    /// pass 2: emit a directive's bytes (`.bss` only grows, it has no bytes)
    fn emit(&mut self, d: &Dir, cur: &mut Sec, bytes: &mut [Vec<u8>; 3], map: &Labels) {
        if let DirKind::Section(s) = d.kind {
            *cur = s;
            return;
        }
        let bss = *cur == Sec::Bss;
        let out = &mut bytes[*cur as usize];
        match d.kind {
            DirKind::Align => {
                let Arg::Int(n) = d.args[0].arg else { return };
                if !bss {
                    out.resize(align_up(out.len() as u32, n as u32) as usize, 0);
                }
            }
            DirKind::Zero => {
                let Arg::Int(n) = d.args[0].arg else { return };
                if !bss {
                    out.resize(out.len() + n as usize, 0);
                }
            }
            kind => {
                let (width, ..) = Self::data_width(kind).unwrap();
                for a in &d.args {
                    let v = match &a.arg {
                        Arg::Int(v) => *v,
                        Arg::Label(name, off) => match map.get(name) {
                            Some(addr) => *addr as i128 + off,
                            None => {
                                self.error(&a.span, format!("undefined label `{name}`"));
                                continue;
                            }
                        },
                        Arg::Expr(e) => match e.eval(Some(map)) {
                            Ok(v) => {
                                let (_, lo, hi) = Self::data_width(kind).unwrap();
                                if !(lo..=hi).contains(&v) {
                                    self.error(
                                        &a.span,
                                        format!("{v} does not fit in {} byte(s)", width),
                                    );
                                    continue;
                                }
                                v
                            }
                            Err(m) => {
                                self.error(&a.span, m);
                                continue;
                            }
                        },
                        Arg::Reg(_) | Arg::Ctl(_) => continue,
                    };
                    out.extend_from_slice(&(v as u32).to_le_bytes()[..width as usize]);
                }
            }
        }
    }

    // ---- building ----

    /// Build one instruction. With `labels == None` (the sizing pass) label
    /// operands are `0`; otherwise they are looked up.
    fn build(
        &mut self,
        insn: &Insn,
        labels: Option<&HashMap<String, u32>>,
    ) -> Option<InstructionData> {
        let info = insn.info;
        if insn.args.len() != info.operands.len() {
            self.error(
                &insn.span,
                format!(
                    "`{}` takes {} operand(s), {} given",
                    info.mnemonic,
                    info.operands.len(),
                    insn.args.len()
                ),
            );
            return None;
        }
        let mut ops = Vec::new();
        for a in &insn.args {
            ops.push(match &a.arg {
                Arg::Reg(r) => Operand::Reg(*r),
                Arg::Ctl(r) => Operand::Ctl(*r),
                Arg::Int(v) => Operand::Int(*v),
                Arg::Expr(e) => match e.eval(labels) {
                    Ok(v) => Operand::Int(v),
                    Err(m) => {
                        self.error(&a.span, m);
                        return None;
                    }
                },
                Arg::Label(name, off) => match labels {
                    None => Operand::Int(0),
                    Some(map) => match map.get(name) {
                        Some(addr) => Operand::Int(*addr as i128 + off),
                        None => {
                            self.error(&a.span, format!("undefined label `{name}`"));
                            return None;
                        }
                    },
                },
            });
        }
        match (info.build)(&ops) {
            Ok(d) => Some(d),
            Err(e) => {
                let n = match &e {
                    BuildError::BadRegister(n)
                    | BuildError::Expected(n, _)
                    | BuildError::OutOfRange(n, _) => *n,
                };
                let span = insn.args[n].span.clone();
                self.error(&span, format!("`{}`: {e}", info.mnemonic));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asm(text: &str) -> Result<Vec<u8>, Vec<Diagnostic>> {
        assemble(Source::new("t.asm", text))
    }

    fn words(bytes: &[u8]) -> Vec<u16> {
        bytes
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    }

    fn titles(r: Result<Vec<u8>, Vec<Diagnostic>>) -> Vec<String> {
        r.unwrap_err()
            .iter()
            .map(|d| d.get_title().unwrap_or("").to_string())
            .collect()
    }

    #[test]
    fn encodes_and_roundtrips() {
        let bytes = asm("start:\n  movimm32 $d0, 0x12345678\n  mov32 $d1, $d0 ; copy\n  syscall\n")
            .unwrap();
        let w = words(&bytes);
        assert_eq!(w.len(), 5);
        let mut at = 0;
        let mut seen = Vec::new();
        while at < w.len() {
            let d = InstructionData::decode(
                w[at],
                *w.get(at + 1).unwrap_or(&0),
                *w.get(at + 2).unwrap_or(&0),
            )
            .unwrap();
            at += d.size() as usize;
            seen.push(d.info().mnemonic);
        }
        assert_eq!(seen, ["movimm32", "mov32", "syscall"]);
        let InstructionData::MovImm32(i) = InstructionData::decode(w[0], w[1], w[2]).unwrap()
        else {
            panic!()
        };
        assert_eq!(i.1, 0x1234_5678);
    }

    #[test]
    fn add_alias_picks_the_immediate_width() {
        let m = |t: &str| {
            let w = words(&asm(t).unwrap());
            InstructionData::decode(w[0], *w.get(1).unwrap_or(&0), *w.get(2).unwrap_or(&0))
                .unwrap()
                .info()
                .mnemonic
        };
        assert_eq!(m("add $d1, 0\n"), "addimm6");
        assert_eq!(m("add $d1, 63\n"), "addimm6");
        assert_eq!(m("ADD $d1, 64\n"), "addimm32");
        assert_eq!(m("add $d1, -1\n"), "addimm32");
        assert_eq!(m("x: add $d1, x\n"), "addimm32");
        assert!(asm("add $d1, $d2\n").is_err());
    }

    #[test]
    fn labels_resolve_forward_and_back() {
        let bytes = asm("a: nop\nmovimm32 $d0, b\nb: movimm32 $d1, a\n").unwrap();
        let w = words(&bytes);
        // nop(1) movimm32(3) -> b is at byte 8
        assert_eq!(w[2], 8);
        assert_eq!(w[5], 0);
    }

    #[test]
    fn negative_immediates_wrap() {
        let w = words(&asm("movimm32 $d0, -1\n").unwrap());
        assert_eq!((w[1], w[2]), (0xFFFF, 0xFFFF));
    }

    #[test]
    fn reports_every_problem() {
        let t = titles(asm(
            "bogus\nmov32 $d0\nmov32 $d9, $d0\nmovimm32 $d0, 0x1_0000_0000\nmov32 $d0, x\nnop\n",
        ));
        assert_eq!(t.len(), 5, "{t:?}");
        for want in [
            "unknown instruction",
            "takes 2 operand",
            "unknown register",
            "out of range",
            "must be Register",
        ] {
            assert!(t.iter().any(|t| t.contains(want)), "{want}: {t:?}");
        }
    }

    #[test]
    fn label_errors() {
        let t = titles(asm("a:\na:\nmovimm32 $d0, nowhere\n"));
        assert!(t.iter().any(|t| t.contains("already defined")), "{t:?}");
        let t = titles(asm("movimm32 $d0, nowhere\n"));
        assert!(t[0].contains("undefined label"), "{t:?}");
    }

    #[test]
    fn origin_shifts_labels() {
        let (bytes, labels) =
            assemble_at(Source::new("t", "a: nop\nmovimm32 $d0, a\n"), 0x1000).unwrap();
        assert_eq!(labels["a"], 0x1000);
        assert_eq!(words(&bytes)[2], 0x1000);
    }

    #[test]
    fn binary_has_text_section_and_entry() {
        let bin = assemble_binary(Source::new(
            "t",
            "other: nop\n_entry: movimm32 $d0, _entry\n",
        ))
        .unwrap();
        assert_eq!(bin.codebase, 0x1000);
        // `other` is one word, so `_entry` is 2 bytes in
        assert_eq!(bin.entry, 0x1002);
        assert_eq!(bin.sections.len(), 1);
        let t = &bin.sections[0];
        assert_eq!((t.name.as_str(), t.perm, t.base), (".text", Perm::RX, 0));
        assert_eq!(t.data.len(), 2 + 6);
        // the label operand is an absolute address
        assert_eq!(words(&t.data)[2], 0x1002);
        assert_eq!(bin.size(), 128 + 32 + 8);
    }

    #[test]
    fn binary_without_entry_label_starts_at_the_first_instruction() {
        let bin = assemble_binary(Source::new("t", "nop\n")).unwrap();
        assert_eq!(bin.entry, 0x1000);
    }

    #[test]
    fn empty_program_is_not_a_binary() {
        assert!(assemble_binary(Source::new("t", "")).is_err());
    }

    #[test]
    fn sections_are_laid_out_on_pages() {
        let bin = assemble_binary(Source::new(
            "t",
            "_entry: movimm32 $d0, counter\n  movimm32 $d1, buf\n\
             .data\n.align 4\ncounter:\n  .word 7, _entry\n  .half 0xBEEF\n  .byte 1, 2\n\
             .bss\nbuf:\n  .zero 10\n",
        ))
        .unwrap();
        let names: Vec<_> = bin.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, [".text", ".data", ".bss"]);
        let (t, d, b) = (&bin.sections[0], &bin.sections[1], &bin.sections[2]);
        assert_eq!((t.base, d.base, b.base), (0, 0x1000, 0x2000));
        assert_eq!((t.perm, d.perm, b.perm), (Perm::RX, Perm::RW, Perm::RW));
        assert_eq!(t.data.len(), 12);
        // .word 7, .word <_entry>, .half, .byte x2
        assert_eq!(d.data, [7, 0, 0, 0, 0x00, 0x10, 0, 0, 0xEF, 0xBE, 1, 2]);
        assert!(b.data.is_empty());
        assert_eq!(b.memsize, 10);
        // label operands are absolute addresses
        let w = words(&t.data);
        assert_eq!(w[1], 0x2000); // counter
        assert_eq!(w[4], 0x3000); // buf
        assert!(bin.validate().is_ok());
    }

    #[test]
    fn align_and_zero() {
        let bin = assemble_binary(Source::new(
            "t",
            "nop\n.data\n.byte 1\n.align 4\na: .byte 2\n.zero 3\nb: .byte 3\n",
        ))
        .unwrap();
        assert_eq!(bin.sections[1].data, [1, 0, 0, 0, 2, 0, 0, 0, 3]);
        let (_, labels) = assemble_at(
            Source::new("t", "nop\n.data\n.byte 1\n.align 4\na: .byte 2\n"),
            0x1000,
        )
        .unwrap();
        assert_eq!(labels["a"], 0x1000 + 0x1000 + 4);
    }

    #[test]
    fn directive_errors() {
        let t = titles(asm(".bogus\n"));
        assert!(t[0].contains("unknown directive"), "{t:?}");
        let t = titles(asm(".bss\n.word 1\n"));
        assert!(t[0].contains("no initial data"), "{t:?}");
        let t = titles(asm(".data\nnop\n"));
        assert!(t[0].contains("must be in `.text`"), "{t:?}");
        let t = titles(asm(
            ".data\n.byte 256\n.half -40000\n.word $d0\n.align 0\n.zero\n",
        ));
        assert_eq!(t.len(), 5, "{t:?}");
        let t = titles(asm(".data\n.byte nowhere\n"));
        assert!(t[0].contains("expected an integer"), "{t:?}");
        let t = titles(asm(".data\n.word nowhere\n"));
        assert!(t[0].contains("undefined label"), "{t:?}");
    }

    #[test]
    fn control_register_operands() {
        // the control register number fills the instruction's `cccc` field
        let value = |m: &str| INSTRUCTIONS.iter().find(|i| i.mnemonic == m).unwrap().value;
        let w = words(&asm("ctlr $cdir\nctlw $cvt\n").unwrap());
        assert_eq!(w[0], value("ctlr") | crate::ControlRegister::CDIR.value());
        assert_eq!(w[1], value("ctlw") | crate::ControlRegister::CVT.value());

        let d = InstructionData::decode(w[1], 0, 0).unwrap();
        assert_eq!(
            d,
            InstructionData::Ctlw(crate::instructions::Ctlw(crate::ControlRegister::CVT))
        );
    }

    #[test]
    fn control_register_errors() {
        // a data register where a control one belongs, and a missing operand
        let t = titles(asm("ctlr $d1\nctlw\n"));
        assert_eq!(t.len(), 2, "{t:?}");
        assert!(
            t.iter()
                .any(|t| t.contains("operand 1 must be ControlRegister")),
            "{t:?}"
        );
        assert!(t.iter().any(|t| t.contains("takes 1 operand")), "{t:?}");
    }

    #[test]
    fn empty_and_comments() {
        assert!(asm("").unwrap().is_empty());
        assert!(asm("; nothing\n// here\n\n").unwrap().is_empty());
    }

    /// the 32-bit immediate of `movimm32` followed by `.data` words
    fn imm(text: &str) -> u32 {
        let w = words(&asm(&format!("movimm32 $d0, {text}\n")).unwrap());
        let InstructionData::MovImm32(i) = InstructionData::decode(w[0], w[1], w[2]).unwrap()
        else {
            panic!()
        };
        i.1 as u32
    }

    fn data_words(src: &str) -> Vec<u32> {
        let b = assemble_sections(Source::new("t.asm", src), 0x1000).unwrap();
        let d = b.binary.sections.iter().find(|s| s.name == ".data").unwrap();
        d.data
            .chunks(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    #[test]
    fn expression_operands() {
        assert_eq!(imm("(1 + 2 * 3)"), 7);
        assert_eq!(imm("((1 + 2) * 3)"), 9);
        assert_eq!(imm("(1 << 2 + 1)"), 8);
        assert_eq!(imm("(0xF0 | 0x0F & 0x3 ^ 1)"), 0xF0 | ((0x0F & 0x3) ^ 1));
        assert_eq!(imm("(~0 & 0xFF)"), 0xFF);
        assert_eq!(imm("(-1 + 3)"), 2);
        assert_eq!(imm("(100 / 7 % 5)"), 4);
        assert_eq!(imm("(0x1000_0000 >> 12) + 1"), 0x10001);
    }

    #[test]
    fn expressions_with_labels_in_every_section() {
        let src = "movimm32 $d0, (t + 1)\nt: syscall\n.data\n.align 4\nd: .word 5\n.bss\nb: .zero 8\n";
        let a = assemble_sections(Source::new("t.asm", src), 0x1000).unwrap();
        let (t, d, b) = (a.labels["t"], a.labels["d"], a.labels["b"]);
        assert!(t < d && d < b);
        let w = words(&a.binary.sections[0].data);
        let InstructionData::MovImm32(i) = InstructionData::decode(w[0], w[1], w[2]).unwrap()
        else {
            panic!()
        };
        assert_eq!(i.1 as u32, t + 1);
        let src = |e: &str| format!("syscall\n.data\n.align 4\nd: .word 5\n.bss\nb: .zero 8\n.data\n.word {e}\n");
        assert_eq!(*data_words(&src("(b - d)")).last().unwrap(), b - d);
        assert_eq!(*data_words(&src("(b >> 2) & 0xFF")).last().unwrap(), (b >> 2) & 0xFF);
        assert_eq!(*data_words(&src("((d >> 2) << 2) | 7")).last().unwrap(), ((d >> 2) << 2) | 7);
    }

    #[test]
    fn expression_errors() {
        let e = |t: &str| titles(asm(&format!("movimm32 $d0, {t}\n")));
        assert!(e("(1 / 0)")[0].contains("division by zero"));
        assert!(e("(1 % 0)")[0].contains("division by zero"));
        assert!(e("(1 << 32)")[0].contains("out of range"));
        assert!(e("(1 >> 40)")[0].contains("out of range"));
        assert!(e("(1 << -1)")[0].contains("out of range"));
        assert!(e("(nope + 1)")[0].contains("undefined label `nope`"));
        assert!(e("(1 +)")[0].contains("unexpected character"));
        assert!(e("()")[0].contains("unexpected character"));
        assert!(e("(1 + 2")[0].contains("expected `)`"));
        assert!(e("(1 + 2) 3")[0].contains("unexpected character"));
        assert!(e("(0x1_0000_0000)")[0].contains("movimm32"));
        let w = titles(asm(".data\n.word (1 << 31) * 2\n"));
        assert!(w[0].contains("does not fit"));
        let t = titles(asm(".data\n.byte (255 + 1)\n"));
        assert!(t[0].contains("expected an integer"), "{t:?}");
    }

    #[test]
    fn plain_operand_forms_are_unchanged() {
        assert_eq!(imm("0x10"), 16);
        assert_eq!(imm("-1"), u32::MAX);
        let w = words(&asm("movimm32 $d0, t + 4\nmovimm32 $d1, t - 2\nt: syscall\n").unwrap());
        let (a, b) = (w[1] as u32 | (w[2] as u32) << 16, w[4] as u32 | (w[5] as u32) << 16);
        assert_eq!(a - b, 6);
        assert!(titles(asm("movimm32 $d0, 1 + 2\n"))[0].contains("invalid integer"));
        assert!(titles(asm("movimm32 $d0, nope\n"))[0].contains("undefined label `nope`"));
        assert!(titles(asm("movimm32 $d0, a >> 1\n"))[0].contains("invalid operand"));
    }

    fn layout(src: &str) -> Labels {
        assemble_sections(Source::new("t.asm", src), 0x1000).unwrap().labels
    }

    fn sym(l: &Labels, n: &str) -> u32 {
        l[n]
    }

    #[test]
    fn layout_symbols_with_text_data_and_bss() {
        let l = layout("nop
nop
.data
.zero 5
.bss
.zero 0x1800
");
        assert_eq!(sym(&l, "__text_start"), 0x1000);
        assert_eq!(sym(&l, "__text_end"), 0x1004);
        assert_eq!(sym(&l, "__data_start"), 0x2000);
        assert_eq!(sym(&l, "__data_end"), 0x2005);
        assert_eq!(sym(&l, "__bss_start"), 0x3000);
        assert_eq!(sym(&l, "__bss_end"), 0x4800);
        assert_eq!(sym(&l, "__image_end"), 0x5000);
    }

    #[test]
    fn layout_symbols_with_empty_sections() {
        // empty `.data`: sits between `.text` and `.bss`, in order
        let l = layout("nop
.bss
.zero 4
");
        assert_eq!(sym(&l, "__data_start"), 0x2000);
        assert_eq!(sym(&l, "__data_end"), 0x2000);
        assert_eq!(sym(&l, "__bss_start"), 0x2000);
        assert_eq!(sym(&l, "__bss_end"), 0x2004);
        assert_eq!(sym(&l, "__image_end"), 0x3000);
        // empty `.data` and `.bss`
        let l = layout("nop
");
        assert_eq!(sym(&l, "__text_end"), 0x1002);
        assert_eq!(sym(&l, "__data_start"), 0x2000);
        assert_eq!(sym(&l, "__data_end"), 0x2000);
        assert_eq!(sym(&l, "__bss_start"), 0x2000);
        assert_eq!(sym(&l, "__bss_end"), 0x2000);
        assert_eq!(sym(&l, "__image_end"), 0x2000);
        // the sections themselves are unaffected by the symbols
        let a = assemble_sections(Source::new("t", "movimm32 $d0, __image_end\n"), 0x1000).unwrap();
        assert_eq!(a.binary.sections.len(), 1);
        assert_eq!(a.binary.sections[0].data.len(), 6);
    }

    #[test]
    fn layout_symbols_in_operands_expressions_and_words() {
        let src = "movimm32 $d0, __image_end\nmovimm32 $d1, __data_end - 4\n\
                   movimm32 $d2, (__image_end - __text_start) >> 12\n\
                   add $d3, __bss_start\n.data\n.word __text_end, (__bss_end + 1)\n.bss\n.zero 3\n";
        let a = assemble_sections(Source::new("t", src), 0x1000).unwrap();
        let w = words(&a.binary.sections[0].data);
        let at = |i: usize| w[i + 1] as u32 | (w[i + 2] as u32) << 16;
        assert_eq!(at(0), 0x4000);
        assert_eq!(at(3), a.labels["__data_end"] - 4);
        assert_eq!(at(6), 3);
        // `add` with a layout symbol takes the long immediate form
        assert_eq!(w.len(), 9 + 3);
        assert_eq!(at(9), 0x3000);
        let d = a.binary.sections.iter().find(|s| s.name == ".data").unwrap();
        let v = |i: usize| u32::from_le_bytes(d.data[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(v(0), a.labels["__text_end"]);
        assert_eq!(v(1), a.labels["__bss_end"] + 1);
    }

    #[test]
    fn layout_symbols_are_ordered_and_page_aligned() {
        for body in ["", ".data\n.zero 1\n", ".bss\n.zero 5000\n", ".data\n.zero 4096\n.bss\n.zero 4096\n"] {
            let l = layout(&format!("nop\n{body}"));
            let v: Vec<u32> = LAYOUT_SYMBOLS.iter().map(|n| l[*n]).collect();
            assert!(v.windows(2).all(|w| w[0] <= w[1]), "{v:?}");
            for n in ["__text_start", "__data_start", "__bss_start", "__image_end"] {
                assert_eq!(l[n] % 4096, 0, "{n}");
            }
            assert!(l["__image_end"] >= l["__bss_end"]);
            assert!(l["__image_end"] - l["__bss_end"] < 4096);
        }
    }

    #[test]
    fn layout_symbol_used_before_any_section_content() {
        let l = layout("movimm32 $d0, __bss_end\n.bss\n.zero 8\n");
        assert_eq!(l["__bss_end"], 0x2008);
        let w = words(&assemble_sections(Source::new("t", "movimm32 $d0, __bss_end\n.bss\n.zero 8\n"), 0x1000).unwrap().binary.sections[0].data);
        assert_eq!(w[1] as u32 | (w[2] as u32) << 16, 0x2008);
    }

    #[test]
    fn layout_symbols_cannot_size_or_be_defined() {
        let t = titles(asm(".bss\n.zero __image_end\n"));
        assert!(t[0].contains("`__image_end` depends on the final layout and cannot size a section"), "{t:?}");
        let t = titles(asm(".align __text_end\n"));
        assert!(t[0].contains("`__text_end` depends on the final layout"), "{t:?}");
        let t = titles(asm(".data\n.zero (__bss_end - 1)\n"));
        assert!(t[0].contains("`__bss_end` depends on the final layout"), "{t:?}");
        let t = titles(asm("__text_start:\n nop\n"));
        assert!(t[0].contains("`__text_start` is reserved for the assembler"), "{t:?}");
        let t = titles(asm("nop\n.data\n__image_end: .word 1\n"));
        assert!(t[0].contains("`__image_end` is reserved for the assembler"), "{t:?}");
    }
}
