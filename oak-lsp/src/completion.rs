//! Completion items.
//!
//! The context decides what is offered:
//! - after a `.`: the members of the type of the chain before it
//!   ([`crate::infer`]), or the unset fields of a `{: T .| }` literal; never
//!   anything else, so `1.` and `).` stay quiet;
//! - after `$`: registers, or only the `$` properties after a `.`;
//! - after `@`: statics; in a type position: the types that fit there, value
//!   types ([`VALUE_TYPES`]) after `NAME const` and in `asm` parameters,
//!   storage types ([`STORAGE_TYPES`]) elsewhere;
//! - elsewhere: keywords, the locals in scope, declarations, and inside `asm`
//!   the instructions, registers and the asm-only keywords.

use ash_asm::{ControlRegister, DataRegister, INSTRUCTIONS};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Documentation, MarkupContent,
    MarkupKind, Range, TextEdit,
};
use oakc::{SECTION_MACROS, STORAGE_TYPES, VALUE_TYPES};

use crate::analysis::{FileData, SymKind, Symbol, operand_name};
use crate::convert::LineIndex;
use crate::infer::{BindKind, BraceKind, Env, Infer, Origin, Ty, Typed, brace_stack, literal_at};
use ash_asm::lang::TokKind;

/// what may start a statement in a fn body
const STATEMENT_KEYWORDS: &[&str] = &[
    "let", "if", "else", "loop", "while", "for", "break", "continue", "return", "match", "const",
    "asm", "deref",
];
/// what may stand inside an expression
const EXPR_KEYWORDS: &[&str] = &["deref", "null", "asm", "const"];
const DECL_KEYWORDS: &[&str] = &["fn", "const", "static", "struct", "union", "asm"];
/// what may start a statement in an `asm` block: `const if` and `report`
const ASM_KEYWORDS: &[&str] = &["const", "report"];

/// Which types fit a type position.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum TypeKind {
    /// a compile-time value: `NAME const T`, an `asm` parameter
    Value,
    /// what memory holds: `static`, a field, `let x:`, a fn parameter, `as`
    Storage,
    /// after `ptr`: a storage type or `opaque`
    Pointee,
}

#[derive(Debug, PartialEq, Eq)]
enum Ctx {
    Register,
    Address,
    Type(TypeKind),
    /// the type after `{:` of a literal
    LiteralType,
    Normal,
}

/// Is char `at` inside a `//` or `/* */` comment or a string?
fn in_comment_or_string(chars: &[char], at: usize) -> bool {
    let at = at.min(chars.len());
    let mut i = 0;
    while i < at {
        match chars[i] {
            '/' if chars.get(i + 1) == Some(&'/') => {
                // to the end of the line
                while i < chars.len() && chars[i] != '\n' {
                    if i >= at {
                        return true;
                    }
                    i += 1;
                }
                if i >= at {
                    return true;
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                loop {
                    if i >= at {
                        return true;
                    }
                    if chars.get(i) == Some(&'*') && chars.get(i + 1) == Some(&'/') {
                        i += 2;
                        break;
                    }
                    if i >= chars.len() {
                        return true;
                    }
                    i += 1;
                }
                continue;
            }
            '"' => {
                i += 1;
                loop {
                    if i >= at {
                        return true;
                    }
                    match chars.get(i) {
                        Some('\\') => i += 2,
                        Some('"') => {
                            i += 1;
                            break;
                        }
                        Some('\n') | None => break,
                        _ => i += 1,
                    }
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// The start of the identifier-ish prefix ending at `at` (a typed `$` or `@`
/// included), the char before it, and the context it implies.
fn prefix(index: &LineIndex, at: usize) -> (usize, Ctx) {
    let chars = index.chars();
    let at = at.min(chars.len());
    let mut s = at;
    while s > 0 && (chars[s - 1].is_alphanumeric() || chars[s - 1] == '_') {
        s -= 1;
    }
    if s > 0 && chars[s - 1] == '$' {
        return (s - 1, Ctx::Register);
    }
    if s > 0 && chars[s - 1] == '@' {
        return (s - 1, Ctx::Address);
    }
    (s, Ctx::Normal)
}

fn item(
    label: impl Into<String>,
    kind: CompletionItemKind,
    detail: Option<String>,
    doc: Option<String>,
    edit_range: Range,
    sort: String,
) -> CompletionItem {
    let label = label.into();
    CompletionItem {
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
            edit_range,
            label.clone(),
        ))),
        label,
        kind: Some(kind),
        detail,
        documentation: doc.filter(|d| !d.is_empty()).map(|value| {
            Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            })
        }),
        sort_text: Some(sort),
        ..Default::default()
    }
}

/// Collects items with a group for the ordering.
struct Out {
    range: Range,
    items: Vec<CompletionItem>,
}

impl Out {
    fn push(
        &mut self,
        group: u8,
        label: impl Into<String>,
        kind: CompletionItemKind,
        detail: Option<String>,
        doc: Option<String>,
    ) {
        let label = label.into();
        let sort = format!("{group}{:04}", self.items.len());
        self.items
            .push(item(label, kind, detail, doc, self.range, sort));
    }
}

const PROP: CompletionItemKind = CompletionItemKind::PROPERTY;

fn props_of_type(env: &Env, ty_name: &str) -> Vec<(&'static str, &'static str)> {
    match ty_name {
        "u8" | "u16" | "u32" | "ptr" => vec![("$size", "size in bytes")],
        n => match env.type_sym(n).map(|id| env.sym(id).kind) {
            Some(SymKind::Struct) => vec![
                ("$size", "size of the struct in bytes, including padding"),
                ("$align", "alignment of the struct in bytes"),
            ],
            Some(_) => vec![
                ("$size", "size of the union in bytes"),
                ("$bits", "width of the union in bits"),
            ],
            None => vec![],
        },
    }
}

fn member_doc(env: &Env, s: &Symbol, field: &str) -> Option<String> {
    let _ = env;
    match s.kind {
        SymKind::Struct => {
            let m = s
                .struct_layout
                .as_ref()?
                .fields
                .iter()
                .find(|m| m.name == field)?;
            let mut d = format!(
                "offset {}, size {} bytes, align {}\n\n`{}.{field}.$offset`, `.$size`",
                m.offset, m.size, m.align, s.name
            );
            if let Some(mem) = s.members.iter().find(|m| m.name == field)
                && !mem.doc.is_empty()
            {
                d.push_str("\n\n");
                d.push_str(&mem.doc);
            }
            Some(d)
        }
        _ => {
            let f = s.layout.as_ref()?.fields.iter().find(|f| f.name == field)?;
            let max = (1u64 << f.width) - 1;
            Some(format!(
                "bits {}..{}, mask `{:#x}`, max `{max:#x}`",
                f.shift,
                f.shift + f.width - 1,
                max << f.shift
            ))
        }
    }
}

fn member_detail(s: &Symbol, field: &str) -> Option<String> {
    match s.kind {
        SymKind::Struct => Some(s.members.iter().find(|m| m.name == field)?.ty.to_string()),
        _ => {
            let f = s.layout.as_ref()?.fields.iter().find(|f| f.name == field)?;
            Some(format!("{} bit(s) at bit {}", f.width, f.shift))
        }
    }
}

/// Members after `base.` (or, with `dollar`, the `$` properties).
fn member_items(env: &Env, inf: &Infer, base: &Typed, dollar: bool, out: &mut Out) {
    let cx = inf.cx();
    let props = |out: &mut Out, list: &[(&str, &str)]| {
        for (name, doc) in list {
            out.push(1, *name, PROP, Some("int".into()), Some(doc.to_string()));
        }
    };
    match &base.ty {
        // `Type.`: members name `Type.field.$offset`; the properties of the type
        Ty::TypeName(n) => {
            let id = env.type_sym(n);
            if !dollar && let Some(id) = id {
                let s = env.sym(id);
                for m in cx.members(base) {
                    out.push(
                        0,
                        m.name.clone(),
                        CompletionItemKind::FIELD,
                        member_detail(s, &m.name),
                        member_doc(env, s, &m.name),
                    );
                }
            }
            props(out, &props_of_type(env, n));
        }
        // `Type.field.`: the properties of the member, and the fields of a
        // struct member
        Ty::Member(o, f) => {
            let Some(id) = env.type_sym(o) else { return };
            let list: Vec<(&str, &str)> = if env.sym(id).kind == SymKind::Struct {
                let Some((_, m)) = env.member_path(o, f) else {
                    return;
                };
                if !dollar {
                    for item in cx.members(base) {
                        let Origin::Member { file, sym, .. } = item.origin else {
                            continue;
                        };
                        let s = env.sym((file, sym));
                        out.push(
                            0,
                            item.name.clone(),
                            CompletionItemKind::FIELD,
                            member_detail(s, &item.name),
                            member_doc(env, s, &item.name),
                        );
                    }
                }
                let mut list = vec![
                    (
                        "$offset",
                        "distance of the field from the start of the struct, in bytes",
                    ),
                    ("$size", "size of the field in bytes"),
                ];
                if matches!(m.ty, Ty::Array(..)) {
                    list.push(("$len", "number of elements of the array field"));
                }
                list
            } else if env.sym(id).fields.iter().any(|(n, _)| n == f) {
                vec![
                    ("$shift", "distance of the field's lowest bit from bit 0"),
                    ("$width", "width of the field in bits"),
                    ("$mask", "the field's bits in place: `max << shift`"),
                    ("$max", "largest value the field holds, unshifted"),
                ]
            } else {
                vec![]
            };
            props(out, &list);
        }
        _ => {
            if dollar {
                // a static: `NAME.$size`, `NAME.$len` of an array
                if let Origin::Sym(fi, si) = base.origin
                    && env.sym((fi, si)).kind == SymKind::Static
                {
                    props(out, &[("$size", "size of the static in bytes")]);
                    if matches!(base.ty, Ty::Array(..)) {
                        props(out, &[("$len", "number of elements of the array")]);
                    }
                } else if base.ty == Ty::Str {
                    props(out, &[("$len", "length of the string in bytes")]);
                }
                return;
            }
            if let Some(a) = cx.aggregate(base) {
                let s = env.sym(a.sym);
                for m in cx.members(base) {
                    out.push(
                        0,
                        m.name.clone(),
                        CompletionItemKind::FIELD,
                        member_detail(s, &m.name),
                        member_doc(env, s, &m.name),
                    );
                }
            }
        }
    }
}

/// The token before the `(` that encloses token `ti`, if any: `Asm` for the
/// parameters of an `asm` declaration.
fn paren_owner(toks: &[ash_asm::lang::Tok], ti: usize) -> Option<&TokKind> {
    let mut depth = 0usize;
    for i in (0..ti.min(toks.len())).rev() {
        match toks[i].kind {
            TokKind::RParen => depth += 1,
            TokKind::LParen if depth == 0 => return i.checked_sub(1).map(|p| &toks[p].kind),
            TokKind::LParen => depth -= 1,
            TokKind::LBrace | TokKind::RBrace => return None,
            _ => {}
        }
    }
    None
}

/// The token index of the first token at or after char `start`.
fn token_from(file: &FileData, start: usize) -> usize {
    // tokens are in order
    let i = file.toks.partition_point(|t| t.span.start.index < start);
    if i < file.toks.len() {
        i
    } else {
        file.toks.len().saturating_sub(1)
    }
}

pub fn complete(file: &FileData, others: &[FileData], at: usize) -> Vec<CompletionItem> {
    let chars = file.index.chars();
    let at = at.min(chars.len());
    if in_comment_or_string(chars, at) {
        return Vec::new();
    }
    let (start, mut ctx) = prefix(&file.index, at);
    let mut out = Out {
        range: file.index.range(start, at),
        items: Vec::new(),
    };
    let env = Env::new(file, others);
    let ti = token_from(file, start);
    let toks = &file.toks;

    // after a `.`: members, and nothing else
    if matches!(ctx, Ctx::Normal | Ctx::Register)
        && start > 0
        && chars[start - 1] == '.'
        && let Some(dot) = toks
            .iter()
            .position(|t| t.kind == TokKind::Dot && t.span.start.index == start - 1)
    {
        let dollar = ctx == Ctx::Register;
        // `{: T .| }`: the fields still to set
        if !dollar && let Some(lit) = literal_at(toks, dot) {
            if let Some(id) = env.type_sym(&lit.ty) {
                let s = env.sym(id);
                let names: Vec<&String> = if s.kind == SymKind::Struct {
                    s.members.iter().map(|m| &m.name).collect()
                } else {
                    s.fields.iter().map(|(n, _)| n).collect()
                };
                for n in names.into_iter().filter(|n| !lit.set.contains(n)) {
                    out.push(
                        0,
                        n.clone(),
                        CompletionItemKind::FIELD,
                        member_detail(s, n),
                        member_doc(&env, s, n),
                    );
                }
            }
            return out.items;
        }
        let mut inf = Infer::new(env);
        inf.lenient = false;
        if let Some(base) = inf.chain_before_dot(dot) {
            member_items(&env, &inf, &base, dollar, &mut out);
        }
        return out.items;
    }

    let stack = brace_stack(toks, ti);
    let top = stack.last().map(|&(_, k)| k);
    let in_asm = stack.iter().any(|&(_, k)| k == BraceKind::Asm);
    let prev = ti.checked_sub(1).map(|i| &toks[i].kind);
    let prev2 = ti.checked_sub(2).map(|i| &toks[i].kind);
    let prev3 = ti.checked_sub(3).map(|i| &toks[i].kind);

    if ctx == Ctx::Normal {
        // the previous word decides whether a type is expected
        let word_before: String = {
            let mut p = start;
            while p > 0 && (chars[p - 1] == ' ' || chars[p - 1] == '\t') {
                p -= 1;
            }
            let mut w = p;
            while w > 0 && (chars[w - 1].is_alphanumeric() || chars[w - 1] == '_') {
                w -= 1;
            }
            // a word needs a gap before the cursor's own prefix
            if p < start {
                chars[w..p].iter().collect()
            } else {
                String::new()
            }
        };
        let colon = prev == Some(&TokKind::Colon);
        if colon {
            let for_var = matches!(prev3, Some(TokKind::Ident(k)) if k == "for")
                && matches!(prev2, Some(TokKind::Ident(_)));
            if prev2 == Some(&TokKind::LBrace) {
                ctx = Ctx::LiteralType;
            } else if for_var || top == Some(BraceKind::Union) {
                // a bound or a width, not a type
            } else if matches!(paren_owner(toks, ti), Some(TokKind::Asm)) {
                // an `asm` parameter takes a compile-time value
                ctx = Ctx::Type(TypeKind::Value);
            } else {
                ctx = Ctx::Type(TypeKind::Storage);
            }
        } else if word_before == "ptr" {
            ctx = Ctx::Type(TypeKind::Pointee);
        } else if matches!(word_before.as_str(), "as" | "static") {
            ctx = Ctx::Type(TypeKind::Storage);
        } else if word_before == "const" && stack.is_empty() {
            ctx = Ctx::Type(TypeKind::Value);
        }
    }

    match ctx {
        Ctx::Register => {
            for (name, value) in DataRegister::TABLE.iter().chain(ControlRegister::TABLE) {
                out.push(
                    0,
                    format!("${}", name.to_ascii_lowercase()),
                    CompletionItemKind::VARIABLE,
                    Some(format!("register {value}")),
                    None,
                );
            }
        }
        Ctx::Address => {
            for (_, f) in env.files() {
                for s in f.symbols.iter().filter(|s| s.kind == SymKind::Static) {
                    out.push(
                        0,
                        format!("@{}", s.name),
                        CompletionItemKind::VARIABLE,
                        Some(s.signature.clone()),
                        Some(s.doc.clone()),
                    );
                }
            }
        }
        Ctx::LiteralType => {
            for (_, f) in env.files() {
                for s in f
                    .symbols
                    .iter()
                    .filter(|s| matches!(s.kind, SymKind::Union | SymKind::Struct))
                {
                    out.push(
                        0,
                        s.name.clone(),
                        CompletionItemKind::STRUCT,
                        Some(s.signature.clone()),
                        Some(s.doc.clone()),
                    );
                }
            }
        }
        Ctx::Type(kind) => {
            let builtin: &[&str] = match kind {
                TypeKind::Value => &VALUE_TYPES,
                TypeKind::Storage | TypeKind::Pointee => &STORAGE_TYPES,
            };
            for t in builtin {
                out.push(1, *t, CompletionItemKind::TYPE_PARAMETER, None, None);
            }
            if kind == TypeKind::Pointee {
                out.push(1, "opaque", CompletionItemKind::TYPE_PARAMETER, None, None);
            }
            // unions are types too, structs only of memory
            for (_, f) in env.files() {
                for s in f.symbols.iter().filter(|s| match s.kind {
                    SymKind::Union => true,
                    SymKind::Struct => kind != TypeKind::Value,
                    _ => false,
                }) {
                    out.push(
                        0,
                        s.name.clone(),
                        CompletionItemKind::STRUCT,
                        Some(s.signature.clone()),
                        Some(s.doc.clone()),
                    );
                }
            }
        }
        Ctx::Normal => normal_items(&env, ti, &stack, top, in_asm, &mut out),
    }
    out.items
}

/// Keywords, locals, declarations, and instructions inside `asm`.
fn normal_items(
    env: &Env,
    ti: usize,
    stack: &[(usize, BraceKind)],
    top: Option<BraceKind>,
    in_asm: bool,
    out: &mut Out,
) {
    let toks = &env.file.toks;
    let prev = ti.checked_sub(1).map(|i| &toks[i].kind);
    let stmt_start = matches!(
        prev,
        None | Some(
            TokKind::Newline
                | TokKind::Semi
                | TokKind::LBrace
                | TokKind::RBrace
                | TokKind::FatArrow
                | TokKind::Const
                | TokKind::Else
        )
    );
    // declaration level
    if stack.is_empty() {
        let after_name = matches!(prev, Some(TokKind::Ident(_)))
            && ti
                .checked_sub(2)
                .is_none_or(|i| matches!(toks[i].kind, TokKind::Newline | TokKind::RBrace));
        if after_name {
            for k in DECL_KEYWORDS {
                out.push(0, *k, CompletionItemKind::KEYWORD, None, None);
            }
            return;
        }
        if stmt_start {
            return;
        }
    }
    // declaration bodies of structs and unions are lists of names
    if matches!(top, Some(BraceKind::Struct)) {
        return;
    }
    if matches!(top, Some(BraceKind::Union)) && stmt_start {
        return;
    }

    let inf = Infer::new(*env);
    // locals, parameters and loop variables in scope
    if !stack.is_empty() {
        for b in inf.visible(ti) {
            let (kind, detail, doc) = match b.kind {
                BindKind::Let => (
                    CompletionItemKind::VARIABLE,
                    format!("let {}: {}", b.name, b.ty),
                    String::new(),
                ),
                BindKind::Param => (
                    CompletionItemKind::VARIABLE,
                    format!("{}: {}", b.name, b.ty),
                    format!("parameter of `{}`", b.owner.as_deref().unwrap_or("the fn")),
                ),
                BindKind::For | BindKind::ConstFor => (
                    CompletionItemKind::VARIABLE,
                    format!("{}: int ({})", b.name, b.header.as_deref().unwrap_or("")),
                    if b.kind == BindKind::ConstFor {
                        "`const for` variable, a compile-time int".to_string()
                    } else {
                        "`for` variable, a runtime counter".to_string()
                    },
                ),
            };
            out.push(0, b.name.clone(), kind, Some(detail), Some(doc));
        }
    }
    // statement keywords at a statement start, expression ones elsewhere
    let keywords: &[&str] = if in_asm {
        ASM_KEYWORDS
    } else if stack.is_empty() {
        &[]
    } else if stmt_start {
        STATEMENT_KEYWORDS
    } else {
        EXPR_KEYWORDS
    };
    for k in keywords {
        out.push(3, *k, CompletionItemKind::KEYWORD, None, None);
    }
    for (_, f) in env.files() {
        for s in &f.symbols {
            let (label, kind) = match s.kind {
                SymKind::Const => (s.name.clone(), CompletionItemKind::CONSTANT),
                SymKind::Static => (s.name.clone(), CompletionItemKind::VARIABLE),
                SymKind::Union | SymKind::Struct => (s.name.clone(), CompletionItemKind::STRUCT),
                SymKind::Fn => (s.name.clone(), CompletionItemKind::FUNCTION),
                SymKind::Asm => (format!("{}!", s.name), CompletionItemKind::FUNCTION),
            };
            out.push(
                1,
                label,
                kind,
                Some(s.signature.clone()),
                Some(s.doc.clone()),
            );
        }
    }
    // the compiler's section-boundary macros
    for name in SECTION_MACROS {
        out.push(
            1,
            format!("{name}!"),
            CompletionItemKind::FUNCTION,
            Some(format!("{name}! (builtin)")),
            crate::docs::section_macro_meaning(name),
        );
    }
    if in_asm {
        for i in INSTRUCTIONS {
            let ops: Vec<String> = i.operands.iter().map(|o| operand_name(*o)).collect();
            out.push(
                4,
                i.mnemonic,
                CompletionItemKind::OPERATOR,
                Some(
                    format!("{} {}", i.mnemonic, ops.join(", "))
                        .trim()
                        .to_string(),
                ),
                Some(i.desc.trim().to_string()),
            );
        }
        for (name, value) in DataRegister::TABLE.iter().chain(ControlRegister::TABLE) {
            out.push(
                5,
                format!("${}", name.to_ascii_lowercase()),
                CompletionItemKind::VARIABLE,
                Some(format!("register {value}")),
                None,
            );
        }
        return;
    }
    // the builtin storage types have properties: `u32.$size`
    for t in STORAGE_TYPES.iter().filter(|t| **t != "fn") {
        out.push(2, *t, CompletionItemKind::TYPE_PARAMETER, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::Url;

    fn items(src: &str, others: &[(&str, &str)]) -> Vec<CompletionItem> {
        let at = src.find('|').expect("marker");
        let text = src.replace('|', "");
        let f = FileData::parse(&Url::parse("file:///tmp/c.oak").unwrap(), &text);
        let o: Vec<FileData> = others
            .iter()
            .map(|(n, t)| FileData::parse(&Url::parse(&format!("file:///tmp/{n}")).unwrap(), t))
            .collect();
        let at = text[..at].chars().count();
        complete(&f, &o, at)
    }

    fn labels(src: &str, marker: &str) -> Vec<String> {
        let src = if marker == "|" {
            src.to_string()
        } else {
            src.replace(marker, "|")
        };
        items(&src, &[]).into_iter().map(|i| i.label).collect()
    }

    const BASE: &str = "M static u32\nK const = 1\nhalt asm(code) {\n  mov $d0, code\n}\n";

    #[test]
    fn registers() {
        let l = labels(&format!("{BASE}x fn {{ asm {{ mov $s| }} }}"), "|");
        assert!(l.contains(&"$sp".to_string()) && l.contains(&"$d0".to_string()));
        assert!(!l.contains(&"syscall".to_string()));
    }

    #[test]
    fn statics_after_at() {
        let l = labels(&format!("{BASE}x fn {{ asm {{ mov $d0, @| }} }}"), "|");
        assert_eq!(l, ["@M"]);
    }

    #[test]
    fn types_after_colon_and_static() {
        let l = labels("p asm(v: |) {}", "|");
        assert!(l.contains(&"int".to_string()) && !l.contains(&"fn".to_string()));
        let l = labels("Q static |", "|");
        assert!(l.contains(&"u32".to_string()) && !l.contains(&"syscall".to_string()));
        // `let x: |`, `ptr |`, `as |`
        let l = labels("E struct {\n a: u32,\n}\nf fn {\n  let x: | = 1\n}\n", "|");
        assert!(
            l.contains(&"E".to_string())
                && l.contains(&"u8".to_string())
                && !l.contains(&"let".to_string()),
            "{l:?}"
        );
        // a union width and a `for` bound are not types
        let l = labels("K const = 3\nU union(u32) {\n a: |\n}\n", "|");
        assert!(
            l.contains(&"K".to_string()) && !l.contains(&"let".to_string()),
            "{l:?}"
        );
        let l = labels("N const = 4\nf fn {\n  for i : |\n}\n", "|");
        assert!(
            !l.contains(&"E".to_string()) && l.contains(&"N".to_string()),
            "{l:?}"
        );
    }

    #[test]
    fn builtins_and_control_registers() {
        let l = labels("x fn { asm { me| } }", "|");
        assert!(l.contains(&"report".to_string()) && !l.contains(&"union".to_string()));
        let l = labels("x fn { asm { mov $c| } }", "|");
        assert!(l.contains(&"$cdir".to_string()));
    }

    #[test]
    fn literal_fields_unset_only() {
        let src = format!(
            "{BASE}Entry union(u32) {{\n perms: 4\n rest: _\n}}\nx fn {{ T[0] = {{: Entry\n .perms = 1,\n .| }} }}"
        );
        assert_eq!(labels(&src, "|"), ["rest"]);
        let src = src.replace(" .perms = 1,\n", "");
        assert_eq!(labels(&src, "|"), ["perms", "rest"]);
        // a struct literal on one line, a partial name, a nested literal
        let s = "C struct {\n a: u32,\n b: u32,\n c: u32,\n}\nx fn {\n  let q = {:C .a = f(1, 2), .b = 3, .c| }\n}\n";
        assert_eq!(labels(s, "|"), ["c"]);
        let s = "In struct {\n x: u8,\n y: u8,\n}\nC struct {\n a: u32,\n i: In,\n}\nx fn {\n  let q = {:C .a = 1, .i = {:In .y = 1, .|}}\n}\n";
        assert_eq!(labels(s, "|"), ["x"]);
        // after `{:` the type
        let s = "In struct {\n x: u8,\n}\nU union(u8) {\n a: 3\n}\nx fn {\n  let q = {:|}\n}\n";
        assert_eq!(labels(s, "|"), ["In", "U"]);
    }

    #[test]
    fn types_after_as() {
        let src = "Entry struct {\n a: u32,\n}\nx fn { let p = 1 as | }";
        let l = labels(src, "|");
        assert!(
            ["ptr", "u8", "u32", "Entry"]
                .iter()
                .all(|t| l.contains(&t.to_string())),
            "{l:?}"
        );
        // after `as ptr` the pointee is a type too
        let l = labels(&src.replace("as |", "as ptr |"), "|");
        assert!(
            l.contains(&"Entry".to_string()) && l.contains(&"opaque".to_string()),
            "{l:?}"
        );
    }

    #[test]
    fn struct_properties() {
        let src = "Context struct {\n flags: u32,\n d0: [2 u8],\n}\nx fn { T = Context.| }";
        assert_eq!(labels(src, "|"), ["flags", "d0", "$size", "$align"]);
        let src = "Context struct {\n flags: u32,\n}\nx fn { T = Context.flags.| }";
        assert_eq!(labels(src, "|"), ["$offset", "$size"]);
        let src = "Context struct {\n flags: u32,\n}\nx fn { T = Context.| }";
        let it = items(src, &[])
            .into_iter()
            .find(|i| i.label == "flags")
            .unwrap();
        assert_eq!(it.detail.as_deref(), Some("u32"));
        let Some(Documentation::MarkupContent(d)) = it.documentation else {
            panic!()
        };
        assert!(d.value.contains("offset 0, size 4"), "{}", d.value);
    }

    #[test]
    fn dollar_after_dot_offers_only_properties() {
        let src = "Context struct {\n flags: u32,\n}\nU union(u8) {\n a: 3\n b: _\n}\nbuf static [8 u8]\nn static u32\nx fn { T = Context.$| }";
        assert_eq!(labels(src, "|"), ["$size", "$align"]);
        assert_eq!(
            labels(&src.replace("Context.$|", "Context.$si|"), "|"),
            ["$size", "$align"]
        );
        assert_eq!(
            labels(&src.replace("Context.$|", "U.a.$|"), "|"),
            ["$shift", "$width", "$mask", "$max"]
        );
        assert_eq!(
            labels(&src.replace("Context.$|", "Context.flags.$|"), "|"),
            ["$offset", "$size"]
        );
        assert_eq!(
            labels(&src.replace("Context.$|", "buf.$|"), "|"),
            ["$size", "$len"]
        );
        assert_eq!(labels(&src.replace("Context.$|", "n.$|"), "|"), ["$size"]);
        assert_eq!(labels(&src.replace("Context.$|", "u8.$|"), "|"), ["$size"]);
        // a local has no `$` properties
        assert!(labels(&src.replace("T = Context.$|", "let q = n\n  q.$|"), "|").is_empty());
        // `.` alone offers the fields of a static, not the properties
        assert!(labels(&src.replace("Context.$|", "n.|"), "|").is_empty());
        // the edit replaces the `$` typed so far
        let it = items(src, &[])
            .into_iter()
            .find(|i| i.label == "$size")
            .unwrap();
        let Some(CompletionTextEdit::Edit(e)) = it.text_edit else {
            panic!()
        };
        assert_eq!(e.range.end.character - e.range.start.character, 1);
    }

    const MATRIX: &str = "H static [2 fn(u32) u32]\ncb fn(a: u32) u32 {\n return a\n}\nIn struct {\n x: u8,\n y: u32,\n}\nC struct {\n flags: u32,\n a: [2 In],\n p: ptr In,\n q: [2 ptr In],\n}\nE union(u32) {\n base: 20\n present: 1\n pad: 11\n}\nS static C\nA static [4 C]\nP static ptr C\nR static [4 ptr C]\nT static [4 E]\nmk fn() C {\n return S\n}\nmkp fn() ptr C {\n return P\n}\n";

    fn at_stmt(stmt: &str) -> Vec<String> {
        labels(
            &format!("{MATRIX}f fn(par: C, pp: ptr C, pe: ptr [4 E]) {{\n  {stmt}\n}}\n"),
            "|",
        )
    }

    #[test]
    fn member_completion_matrix() {
        let c = ["flags", "a", "p", "q"];
        let i = ["x", "y"];
        for (stmt, want) in [
            // statics
            ("S.|", &c[..]),
            ("S.|x = 1", &c),
            ("S.fl|", &c),
            ("A[1].|", &c),
            ("A[1 + 1].|", &c),
            ("A[0].a[1].|", &i),
            ("S.a[0].|", &i),
            ("S.p[0].|", &i),
            ("S.q[1][0].|", &i),
            ("R[0][1].|", &c),
            ("&S.|", &c),
            ("&A[0].a[1].|", &i),
            ("let z = S.|", &c),
            ("deref pp.|", &c),
            ("deref P.|", &[]),
            ("P[0].|", &c),
            // locals, params, annotated lets
            ("par.|", &c),
            ("pp.|", &c),
            ("pp.a[0].|", &i),
            ("let l = S\n  l.|", &c),
            ("let l = A[2]\n  l.|", &c),
            ("let l = pp\n  l.|", &c),
            ("let l: ptr C = 0\n  l.|", &c),
            ("let l: C = S\n  l.|", &c),
            ("let l = mk()\n  l.|", &c),
            ("let l = mkp()\n  l.|", &c),
            ("let l = 0 as ptr C\n  l.|", &c),
            ("let l = R[0]\n  l.|", &c),
            ("let l = P + 1\n  l.|", &c),
            ("let l = deref pp\n  l.|", &c),
            ("let l = &S\n  l.|", &c),
            ("let l = &S.a[1]\n  l.|", &i),
            ("let l = pp.q[0]\n  l.|", &i),
            ("pe[1].|", &["base", "present", "pad"]),
            ("pe.|", &["base", "present", "pad"]),
            ("let l = T[1]\n  l.|", &["base", "present", "pad"]),
            ("let l: E = T[1]\n  l.|", &["base", "present", "pad"]),
            // inline casts and calls
            ("(0 as ptr C).|", &c),
            ("(par.p).|", &[]),
            ("mk().|", &c),
            ("mkp().|", &c),
            ("mk().a[0].|", &i),
            ("A[par.flags].a[pp.flags + 1].|", &i),
            ("A[pp.a[1].x].|", &c),
            ("H[0].|", &[]),
            ("cb.|", &[]),
            ("let q = S\n  asm { mov $d0, q.| }", &[]),
            ("asm { mov $d0, S.| }", &c),
            ("asm { mov $d0, S.flags.| }", &[]),
            ("asm { mov $d0, @S.| }", &[]),
            ("asm { mov $d0, .| }", &[]),
            ("asm { mov $d0, 1.| }", &[]),
            ("asm { mov $d0, $d1.| }", &[]),
            // types
            ("C.fl|", &["flags", "a", "p", "q", "$size", "$align"]),
            ("E.|", &["base", "present", "pad", "$size", "$bits"]),
            ("C.flags.|", &["$offset", "$size"]),
            ("E.base.|", &["$shift", "$width", "$mask", "$max"]),
            // nothing
            ("1.|", &[]),
            ("par.flags.|", &[]),
            ("mk().flags.|", &[]),
            ("(1 + 2).|", &[]),
            ("\"abc\".|", &[]),
            ("P.|", &[]),
            ("A.|", &[]),
            ("R[1].|", &[]),
            ("S.p.|", &[]),
            ("zzz.|", &[]),
            ("1..|", &[]),
            ("$d0.|", &[]),
            ("S.flags.|", &[]),
            ("f(par).|", &[]),
        ] {
            assert_eq!(at_stmt(stmt), want, "{stmt}");
        }
    }

    #[test]
    fn broken_code_elsewhere_does_not_hide_the_valid_part() {
        let tail =
            "C struct {\n a: u32,\n b: u32,\n}\nS static C\nok fn {\n  let q = S\n  q.a = 1\n}\n";
        // the fn being edited has a half-typed line and bad lines around it
        for broken in [
            "f fn {\n  let = = 1\n  S.|\n  let z = (1 +\n}\n",
            "f fn {\n  S.|",
            "f fn {\n  if S.a == {\n  S.|\n",
            "f fn(a: ptr, ) {\n  S.|\n}\n",
            "f fn {\n  S.|\n  x.\n  .\n  ..\n  S.a.\n}\n",
        ] {
            // the valid declarations after it, and before it
            let l = labels(&format!("{broken}\n{tail}"), "|");
            assert_eq!(l, ["a", "b"], "after: {broken}");
            let l = labels(&format!("{tail}{broken}"), "|");
            assert_eq!(l, ["a", "b"], "before: {broken}");
        }
        // and the declarations after a broken fn are still symbols
        let l = labels(
            &format!("f fn {{\n  (((\n}}\n{tail}g fn {{\n  let k = S\n  k.|\n}}\n"),
            "|",
        );
        assert_eq!(l, ["a", "b"]);
        // an unfinished `let` still scopes for what follows
        let l = labels(
            &format!("{tail}g fn {{\n  let k = S\n  let w = \n  k.|\n}}\n"),
            "|",
        );
        assert_eq!(l, ["a", "b"]);
    }

    #[test]
    fn not_in_comments_or_strings() {
        let pre = format!("{MATRIX}f fn {{\n");
        assert!(labels(&format!("{pre}  // S.|\n}}\n"), "|").is_empty());
        assert!(labels(&format!("{pre}  /* S.|\n */\n}}\n"), "|").is_empty());
        assert!(labels(&format!("{pre}  x = \"S.|\"\n}}\n"), "|").is_empty());
        // after the comment ended it works again
        assert_eq!(
            labels(&format!("{pre}  /* c */ S.|\n}}\n"), "|"),
            ["flags", "a", "p", "q"]
        );
        assert!(
            labels(&format!("{pre}  // a // b\n  fo|\n}}\n"), "|").contains(&"for".to_string())
        );
    }

    #[test]
    fn static_fields() {
        let d = "In struct {\n x: u8,\n}\nC struct {\n flags: u32,\n a: [2 In],\n}\nS static C\nA static [4 C]\nP static ptr C\n";
        assert_eq!(labels(&format!("{d}x fn {{ S.| }}"), "|"), ["flags", "a"]);
        assert_eq!(
            labels(&format!("{d}x fn {{ A[1 + 1].| }}"), "|"),
            ["flags", "a"]
        );
        assert_eq!(labels(&format!("{d}x fn {{ A[0].a[1].| }}"), "|"), ["x"]);
        // not accepted by the compiler: unindexed array, static pointer
        for bad in ["A.|", "P.|"] {
            assert!(labels(&format!("{d}x fn {{ {bad} }}"), "|").is_empty());
        }
    }

    #[test]
    fn static_struct_from_a_core_like_import() {
        let core = "usz union(u32) {\n v: _\n}\nContext struct {\n flags: u32,\n}\nProcessControlBlock struct(512) {\n  pid: usz,\n  status: u8,\n  context: Context,\n  kstack: ptr opaque,\n}\n";
        let main = "KERNEL_PCB static ProcessControlBlock\nx fn {\n  KERNEL_PCB.|pid = 0\n}\n";
        let l: Vec<_> = items(main, &[("core.oak", core)])
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(l, ["pid", "status", "context", "kstack"]);
        let main = main.replace("KERNEL_PCB.|pid", "KERNEL_PCB.context.|");
        let l: Vec<_> = items(&main, &[("core.oak", core)])
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(l, ["flags"]);
    }

    #[test]
    fn union_properties() {
        let u = "E union(u8) {\n a: 3\n b: _\n}\n";
        assert_eq!(
            labels(&format!("{u}x fn {{ T = E.| }}"), "|"),
            ["a", "b", "$size", "$bits"]
        );
        assert_eq!(
            labels(&format!("{u}x fn {{ T = E.a.| }}"), "|"),
            ["$shift", "$width", "$mask", "$max"]
        );
        let src = format!("{u}x fn(v: E) {{ v.| }}");
        assert_eq!(labels(&src, "|"), ["a", "b"]);
        let it = items(&src, &[]).into_iter().next().unwrap();
        assert_eq!(it.detail.as_deref(), Some("3 bit(s) at bit 5"));
    }

    #[test]
    fn items_are_ordered_fields_first_and_replace_the_prefix() {
        let src = "C struct {\n zeta: u32,\n alpha: u32,\n}\nS static C\nx fn { S.al| }";
        let mut v = items(src, &[]);
        assert_eq!(
            v.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["zeta", "alpha"]
        );
        v.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
        assert_eq!(v[0].label, "zeta");
        let Some(CompletionTextEdit::Edit(e)) = &v[0].text_edit else {
            panic!()
        };
        assert_eq!(e.range.end.character - e.range.start.character, 2);
        // types: fields come before properties
        let v = items("C struct {\n zeta: u32,\n}\nx fn { C.| }", &[]);
        assert_eq!(
            v.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["zeta", "$size", "$align"]
        );
        assert!(v[0].sort_text < v[1].sort_text);
    }

    #[test]
    fn section_macros_are_offered() {
        let l = labels(&format!("{BASE}x fn {{ asm {{ mov $d0, TE| }} }}"), "|");
        assert!(l.contains(&"TEXT_START!".to_string()), "{l:?}");
        assert!(l.contains(&"IMAGE_END!".to_string()), "{l:?}");
    }

    #[test]
    fn normal() {
        let l = labels(&format!("{BASE}x fn {{ asm {{ ha| }} }}"), "|");
        for want in ["K", "M", "halt!", "syscall"] {
            assert!(l.contains(&want.to_string()), "{want}");
        }
        let l = labels("p asm(code) { mo| }", "|");
        assert!(l.contains(&"code".to_string()));
        // instructions only inside asm
        let l = labels(&format!("{BASE}x fn {{\n  sy|\n}}\n"), "|");
        assert!(
            !l.contains(&"syscall".to_string()) && l.contains(&"let".to_string()),
            "{l:?}"
        );
        // declaration keywords after a name at the top level
        let l = labels("foo |", "|");
        assert_eq!(l, ["fn", "const", "static", "struct", "union", "asm"]);
    }

    #[test]
    fn locals_are_scoped() {
        let src = "G static u32\nf fn(par: u32) {\n  let before = 1\n  if before {\n    let inner = 2\n    in|\n  }\n  let after = 3\n  af|\n}\ng fn {\n  zz|\n}\n";
        let first = labels(&src.replacen("  af|\n", "  af\n", 1), "|");
        for want in ["before", "inner", "par", "G", "f", "let", "in".trim()] {
            if want == "in" {
                continue;
            }
            assert!(first.contains(&want.to_string()), "{want}: {first:?}");
        }
        assert!(!first.contains(&"after".to_string()), "{first:?}");
        // after the block: no `inner`, and `after` is visible after its let
        let second = labels(
            &src.replacen("    in|\n", "    in\n", 1)
                .replacen("  zz|\n", "  zz\n", 1),
            "|",
        );
        assert!(
            second.contains(&"after".to_string()) && second.contains(&"before".to_string()),
            "{second:?}"
        );
        assert!(!second.contains(&"inner".to_string()), "{second:?}");
        // another fn sees none of them
        let third = labels(
            &src.replacen("  af|\n", "  af\n", 1)
                .replacen("    in|\n", "    in\n", 1),
            "|",
        );
        assert!(
            !third.contains(&"before".to_string()) && !third.contains(&"par".to_string()),
            "{third:?}"
        );
        // a local is not visible in its own initializer
        let l = labels("f fn {\n  let selfref = sel|\n}\n", "|");
        assert!(!l.contains(&"selfref".to_string()), "{l:?}");
        // loop variables
        let l = labels(
            "f fn {\n  for ii : 0 < 4 {\n    i|\n  }\n  const for jj < 2 {\n    j|\n  }\n}\n",
            "|",
        );
        assert!(
            l.contains(&"ii".to_string()) || l.contains(&"jj".to_string()),
            "{l:?}"
        );
        let l = labels("f fn {\n  for ii : 0 < 4 {\n  }\n  i|\n}\n", "|");
        assert!(!l.contains(&"ii".to_string()), "{l:?}");
    }

    #[test]
    fn statement_vs_expression_keywords() {
        let l = labels("f fn {\n  x = |\n}\n", "|");
        assert!(
            l.contains(&"deref".to_string())
                && l.contains(&"null".to_string())
                && !l.contains(&"loop".to_string()),
            "{l:?}"
        );
        let l = labels("f fn {\n  |\n}\n", "|");
        assert!(
            l.contains(&"loop".to_string())
                && l.contains(&"while".to_string())
                && l.contains(&"let".to_string()),
            "{l:?}"
        );
    }

    /// the fixture used to be the live os.oak: the same shapes, owned by the test
    #[test]
    fn kernel_like_fixture() {
        let core = "usz union(u32)\nContext struct {\n  flags: usz,\n  sp: usz,\n}\nProcessControlBlock struct(512) {\n  pid: usz,\n  status: u8,\n  context: Context,\n  kstack: ptr opaque,\n}\nMemPageEntry union(u32) {\n  base: 20\n  padding: _\n  present: 1\n}\nPROC_DIR static [1024 ptr ProcessControlBlock]\nKERNEL_TABLES static ptr MemPageEntry\n";
        let main = "KERNEL_PCB static ProcessControlBlock\nuse_pcb fn {\n  KERNEL_PCB.|pid = 0\n  let e = KERNEL_TABLES + 1\n  e.present = 1\n  let q = PROC_DIR[3]\n  q.|\n}\n";
        let l: Vec<_> = items(main, &[("core.oak", core)])
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert!(
            l.contains(&"pid".to_string()) && l.contains(&"context".to_string()),
            "{l:?}"
        );
        // `e` is a pointer to a union; `q` a pointer to the pcb
        let m2 = main
            .replace("KERNEL_PCB.|pid", "KERNEL_PCB.pid")
            .replace("q.|", "e.|");
        let l: Vec<_> = items(&m2, &[("core.oak", core)])
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(l, ["base", "padding", "present"]);
        let m3 = main.replace("KERNEL_PCB.|pid", "KERNEL_PCB.pid");
        let l: Vec<_> = items(&m3, &[("core.oak", core)])
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(l, ["pid", "status", "context", "kstack"]);
    }

    /// value types after `NAME const` and in asm parameters, storage types
    /// where memory is described; the compiler rejects the others
    #[test]
    fn types_by_position() {
        let decls = "U union(u8) {\n a: _\n}\nC struct {\n x: u32,\n}\n";
        let value = ["int", "str", "reg", "ctl", "mem", "addr", "any", "U"];
        let storage = ["u8", "u16", "u32", "ptr", "U", "C"];
        let has = |l: &[String], want: &[&str], not: &[&str]| {
            for w in want {
                assert!(l.contains(&w.to_string()), "{w} missing: {l:?}");
            }
            for n in not {
                assert!(!l.contains(&n.to_string()), "{n} offered: {l:?}");
            }
        };
        let at = |tail: &str| labels(&format!("{decls}{tail}"), "|");
        // value positions
        for tail in ["K const |", "p asm(v: |) {}", "p asm(a: int, v: |) {}"] {
            has(
                &at(tail),
                &value,
                &["u8", "u32", "ptr", "C", "opaque", "let"],
            );
        }
        // storage positions
        for tail in [
            "S static |",
            "D struct {\n f: |\n}\n",
            "f fn(a: |) {}",
            "f fn {\n  let x: | = 0\n}\n",
            "f fn {\n  let x = 0 as |\n}\n",
        ] {
            has(&at(tail), &storage, &["int", "str", "any", "opaque", "let"]);
        }
        // after `ptr`, `opaque` too
        for tail in ["S static ptr |", "f fn {\n  let x = 0 as ptr |\n}\n"] {
            let l = at(tail);
            has(&l, &storage, &["int", "any"]);
            has(&l, &["opaque"], &[]);
        }
        // the compiler agrees: a value type in a static, a storage type in a const
        let o = oakc::compile(chisel::Source::new("t.oak", "S static int\n"));
        assert!(
            o.diagnostics
                .iter()
                .any(|d| d.render().contains("not a storage type"))
        );
        let o = oakc::compile(chisel::Source::new("t.oak", "K const u8 = 1\n"));
        assert!(!o.diagnostics.is_empty());
    }

    /// an asm block takes instructions, `const if`, `report`, macros and
    /// registers, not the statements of a fn body
    #[test]
    fn asm_block_keywords() {
        let l = labels(&format!("{BASE}x fn {{\n  asm {{\n    |\n  }}\n}}\n"), "|");
        for want in [
            "const",
            "report",
            "mov32",
            "halt!",
            "TEXT_START!",
            "$d0",
            "$sp",
            "K",
        ] {
            assert!(l.contains(&want.to_string()), "{want}: {l:?}");
        }
        for not in [
            "let", "loop", "while", "for", "return", "break", "fn", "static", "deref", "u32", "int",
        ] {
            assert!(!l.contains(&not.to_string()), "{not}: {l:?}");
        }
        // the same in an asm declaration
        let l = labels("p asm(code) {\n  co|\n}\n", "|");
        assert!(
            l.contains(&"code".to_string()) && !l.contains(&"let".to_string()),
            "{l:?}"
        );
        // the keywords offered are all the parser's or the lexer's
        for k in ASM_KEYWORDS
            .iter()
            .chain(STATEMENT_KEYWORDS)
            .chain(EXPR_KEYWORDS)
            .chain(DECL_KEYWORDS)
            .filter(|k| !matches!(**k, "report" | "null"))
        {
            assert!(!crate::analysis::valid_name(k), "{k}");
        }
    }

    /// the doc of a struct field names the struct, wherever the field is
    #[test]
    fn struct_field_doc_names_the_type() {
        let src = "Context struct {\n a: u32,\n b: u32,\n}\nx fn { T = Context.| }";
        for (field, off) in [("a", 0), ("b", 4)] {
            let it = items(src, &[])
                .into_iter()
                .find(|i| i.label == field)
                .unwrap();
            let Some(Documentation::MarkupContent(d)) = it.documentation else {
                panic!()
            };
            assert!(
                d.value.contains(&format!("offset {off},"))
                    && d.value.contains(&format!("`Context.{field}.$offset`")),
                "{}",
                d.value
            );
        }
    }
}
