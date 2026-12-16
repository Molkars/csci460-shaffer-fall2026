//! Per-file symbol tables built from the oak front end, plus the queries the
//! language server answers from them (hover, definition, symbols).
//!
//! Everything chisel hands out is `Rc` based, so the syntax tree never leaves
//! this module: it is flattened into plain owned data (char index ranges).
//! Locals and expression types come from [`crate::infer`].

use std::collections::HashMap;
use std::rc::Rc;

use ash_asm::lang::{self, DeclKind, FieldWidth, Tok, TokKind};
use chisel::{Source, Spanned};
use lsp_types::Url;

use crate::convert::LineIndex;
use crate::docs::{self, MemberLayout, StructLayout, UnionLayout};
use crate::infer::{BindKind, Binding, Env, Infer, Origin, Ty, Typed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymKind {
    Const,
    Static,
    Union,
    Struct,
    Fn,
    Asm,
}

/// `[start, end)` in chars
pub type CharRange = (usize, usize);

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub ty: Option<String>,
    pub ty_val: Option<Ty>,
}

/// A field of a struct, with the type as declared.
#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    pub range: CharRange,
    pub ty: Ty,
    /// `//` lines directly above the field
    pub doc: String,
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: SymKind,
    /// the name at the declaration
    pub name_range: CharRange,
    /// the whole declaration
    pub full_range: CharRange,
    /// e.g. `halt asm(code)`
    pub signature: String,
    /// value of a const, as oakc computes it
    pub value: Option<oakc::Value>,
    pub params: Vec<Param>,
    /// `//` and `///` comment lines directly above the declaration
    pub doc: String,
    /// bit layout of a union, when it can be computed
    pub layout: Option<UnionLayout>,
    /// byte layout of a struct, when it can be computed
    pub struct_layout: Option<StructLayout>,
    /// the name of each field of a union or struct, at its declaration
    pub fields: Vec<(String, CharRange)>,
    /// the fields of a struct with their declared types (also without a layout)
    pub members: Vec<Member>,
    /// a static's declared type, a const's declared type
    pub ty: Option<Ty>,
    /// for a fn: its declared return type
    pub ret_ty: Option<Ty>,
    /// bytes of a static, struct or union
    pub size: Option<u32>,
    /// element count of an array static
    pub len: Option<u32>,
    /// markdown for the hover: sizes, sections, field tables, bodies
    pub facts: String,
}

/// A parsed oak file. Cheap to clone: the server caches one per text and
/// hands out shares of it.
#[derive(Clone)]
pub struct FileData(Rc<ParsedFile>);

impl std::ops::Deref for FileData {
    type Target = ParsedFile;
    fn deref(&self) -> &ParsedFile {
        &self.0
    }
}

pub struct ParsedFile {
    pub uri: Url,
    pub index: LineIndex,
    pub symbols: Vec<Symbol>,
    pub toks: Vec<Tok>,
    /// the source, for the analysis of the files that import this one
    pub source: Rc<Source>,
    /// the indices in `symbols` of each name, in order
    names: HashMap<String, Vec<usize>>,
    /// what oakc computed for the file with its imports: layouts, const
    /// values, static placement
    pub analysis: oakc::Analysis,
    /// whether the file parsed without errors
    #[cfg(test)]
    pub parse_ok: bool,
}

pub fn source_id(uri: &Url) -> String {
    uri.to_file_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| uri.to_string())
}

/// Whether token `i` starts a top-level declaration: a name at the left
/// margin followed by a declaration keyword.
fn decl_start(toks: &[Tok], i: usize) -> bool {
    toks[i].span.start.column == 1
        && matches!(toks[i].kind, TokKind::Ident(_))
        && toks.get(i + 1).is_some_and(|n| {
            matches!(
                n.kind,
                TokKind::Fn
                    | TokKind::Const
                    | TokKind::Static
                    | TokKind::Struct
                    | TokKind::Union
                    | TokKind::Asm
            )
        })
}

impl FileData {
    /// A file alone, importing nothing.
    #[cfg(test)]
    pub fn parse(uri: &Url, text: &str) -> FileData {
        Self::parse_with(uri, text, &[])
    }

    /// Like `parse`, but layouts may use the declarations of `imports`
    /// (e.g. a union declared in `core.oak`).
    pub fn parse_with(uri: &Url, text: &str, imports: &[FileData]) -> FileData {
        let source = Source::new(source_id(uri), text);
        let index = LineIndex::new(text);
        let mut lex_diags = Vec::new();
        let toks = lang::lex(&source, &mut lex_diags);
        let imported: Vec<_> = imports.iter().map(|f| f.source.clone()).collect();
        let analysis = oakc::analyze(source.clone(), &imported);
        let parsed = lang::parse_toks(source.clone(), toks.clone(), lex_diags);
        let mut symbols = collect_symbols(&parsed.file, &analysis, &index);
        // a fn with an unclosed brace swallows what follows it: recover the
        // declarations that start at the left margin and went missing
        let parse_ok = parsed.diagnostics.is_empty();
        if !parse_ok {
            let starts: Vec<usize> = (0..toks.len()).filter(|&i| decl_start(&toks, i)).collect();
            let known: std::collections::HashSet<usize> =
                symbols.iter().map(|s| s.name_range.0).collect();
            let eof = toks.last().cloned();
            let mut recovered = Vec::new();
            for (k, &from) in starts.iter().enumerate() {
                if known.contains(&toks[from].span.start.index) {
                    continue;
                }
                // the tokens of this declaration alone, up to the next one
                let to = starts.get(k + 1).copied().unwrap_or(toks.len());
                let mut seg: Vec<Tok> = toks[from..to]
                    .iter()
                    .filter(|t| !matches!(t.kind, TokKind::Eof))
                    .cloned()
                    .collect();
                seg.extend(eof.clone());
                let seg = lang::parse_toks(source.clone(), seg, Vec::new());
                recovered.extend(collect_symbols(&seg.file, &analysis, &index));
            }
            symbols.extend(recovered);
            symbols.sort_by_key(|s| s.name_range.0);
        }
        let mut names: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, s) in symbols.iter().enumerate() {
            names.entry(s.name.clone()).or_default().push(i);
        }
        FileData(Rc::new(ParsedFile {
            uri: uri.clone(),
            index,
            symbols,
            toks,
            source,
            names,
            analysis,
            #[cfg(test)]
            parse_ok,
        }))
    }

    /// whether `self` and `other` are one parse
    #[cfg(test)]
    pub fn same(&self, other: &FileData) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    #[cfg(test)]
    pub fn symbol(&self, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|s| s.name == name)
    }

    /// the indices in `symbols` of the declarations named `name`, in order
    pub fn named(&self, name: &str) -> &[usize] {
        self.names.get(name).map_or(&[], |v| v)
    }

    /// the text of a char range
    pub fn text(&self, r: CharRange) -> String {
        self.index
            .chars()
            .get(r.0..r.1.min(self.index.len()))
            .map(|c| c.iter().collect())
            .unwrap_or_default()
    }
}

fn collect_symbols(file: &lang::File, analysis: &oakc::Analysis, index: &LineIndex) -> Vec<Symbol> {
    let mut out = Vec::new();
    for d in &file.decls {
        let name = d.name.name.clone();
        let name_range = (d.name.span.start.index, d.name.span.end.index);
        let full_range = (
            d.span.start.index.min(name_range.0),
            d.span.end.index.max(name_range.1).min(index.len()),
        );
        let mut value = None;
        let mut params = Vec::new();
        let mut layout = None;
        let mut struct_layout = None;
        let mut fields = Vec::new();
        let mut members = Vec::new();
        let mut ty = None;
        let mut ret_ty = None;
        let mut mode = "";
        let mut size = None;
        let mut len = None;
        let mut facts = String::new();
        let (kind, signature) = match &d.kind {
            DeclKind::Const(c) => {
                value = analysis.consts.get(&name).cloned();
                ty = Some(c.ty.as_ref().map_or(Ty::Int, Ty::from_ref));
                let t =
                    c.ty.as_ref()
                        .map_or(String::new(), |t| format!(" {}", type_text(t)));
                (
                    SymKind::Const,
                    format!("{name} const{t} = {}", c.value.raw_content()),
                )
            }
            DeclKind::Static(s) => {
                ty = Some(Ty::from_ref(&s.ty));
                if let Some(p) = analysis.statics.get(&name) {
                    (size, len) = (Some(p.size), p.len);
                    let count = len.map_or(String::new(), |n| format!(" ({n} elements)"));
                    facts = format!(
                        "type `{}`{count}, size {} bytes (`{name}.$size`), aligned to {}, in `{}`.\n\n`@{name}` is its address",
                        type_text(&s.ty),
                        p.size,
                        p.align,
                        p.section
                    );
                    if len.is_some() {
                        facts.push_str(&format!("; `{name}.$len` is the element count"));
                    }
                } else {
                    facts = "`@name` is its address".to_string();
                }
                let init = s
                    .init
                    .as_ref()
                    .map_or(String::new(), |e| format!(" = {}", e.raw_content()));
                let align = s
                    .align
                    .as_ref()
                    .map_or(String::new(), |e| format!("align({}) ", e.raw_content()));
                (
                    SymKind::Static,
                    format!("{name} static {align}{}{init}", type_text(&s.ty)),
                )
            }
            DeclKind::Union(u) => {
                layout = analysis.unions.get(&name).cloned();
                size = layout.as_ref().map(|l| l.size());
                fields = u
                    .fields
                    .iter()
                    .flatten()
                    .map(|f| {
                        (
                            f.name.name.clone(),
                            (f.name.span.start.index, f.name.span.end.index),
                        )
                    })
                    .collect();
                if let Some(l) = &layout {
                    facts = format!(
                        "size {} bits ({} bytes): `{name}.$size`, `{name}.$bits`.",
                        l.bits,
                        l.bits / 8
                    );
                    if !l.fields.is_empty() {
                        facts.push_str("\n\n| field | bits | shift | mask |\n|---|---|---|---|\n");
                        for f in &l.fields {
                            let mask = (((1u64 << f.width) - 1) << f.shift) as u32;
                            facts.push_str(&format!(
                                "| `{}` | {} | {} | `{mask:#x}` |\n",
                                f.name, f.width, f.shift
                            ));
                        }
                    }
                }
                let fields = u.fields.as_ref().map_or(String::new(), |fs| {
                    let list: Vec<_> = fs
                        .iter()
                        .map(|f| match &f.width {
                            FieldWidth::Bits(e) => format!("{}: {}", f.name.name, e.raw_content()),
                            FieldWidth::Fill(_) => format!("{}: _", f.name.name),
                        })
                        .collect();
                    format!(" {{ {} }}", list.join(", "))
                });
                (
                    SymKind::Union,
                    format!("{name} union({}){fields}", type_text(&u.subtype)),
                )
            }
            DeclKind::Struct(st) => {
                struct_layout = analysis.structs.get(&name).map(|l| StructLayout {
                    size: l.size,
                    align: l.align,
                    fields: l
                        .fields
                        .iter()
                        .map(|m| MemberLayout {
                            name: m.name.clone(),
                            offset: m.offset,
                            size: m.size,
                            align: m.align,
                            ty: st
                                .fields
                                .iter()
                                .find(|f| f.name.name == m.name)
                                .map_or(m.ty.clone(), |f| type_text(&f.ty)),
                        })
                        .collect(),
                });
                size = struct_layout.as_ref().map(|l| l.size);
                fields = st
                    .fields
                    .iter()
                    .map(|f| {
                        (
                            f.name.name.clone(),
                            (f.name.span.start.index, f.name.span.end.index),
                        )
                    })
                    .collect();
                members = st
                    .fields
                    .iter()
                    .map(|f| {
                        let r = (f.name.span.start.index, f.name.span.end.index);
                        Member {
                            name: f.name.name.clone(),
                            range: r,
                            ty: Ty::from_ref(&f.ty),
                            doc: doc_above(index, index.position(r.0).line),
                        }
                    })
                    .collect();
                if let Some(l) = &struct_layout {
                    facts = format!(
                        "size {} bytes (`{name}.$size`), aligned to {} (`{name}.$align`).\n\n| field | type | offset | size |\n|---|---|---|---|\n",
                        l.size, l.align
                    );
                    for f in &l.fields {
                        facts.push_str(&format!(
                            "| `{}` | `{}` | {} | {} |\n",
                            f.name, f.ty, f.offset, f.size
                        ));
                    }
                }
                let list: Vec<_> = st
                    .fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name.name, type_text(&f.ty)))
                    .collect();
                (
                    SymKind::Struct,
                    format!("{name} struct {{ {} }}", list.join(", ")),
                )
            }
            DeclKind::Fn(f) => {
                params = f
                    .params
                    .iter()
                    .map(|p| Param {
                        name: p.name.name.clone(),
                        ty: p.ty.as_ref().map(type_text),
                        ty_val: p.ty.as_ref().map(Ty::from_ref),
                    })
                    .collect();
                let mut sig = format!("{name} fn");
                if !f.params.is_empty() {
                    let ps: Vec<String> = params
                        .iter()
                        .map(|p| match &p.ty {
                            Some(t) => format!("{}: {t}", p.name),
                            None => p.name.clone(),
                        })
                        .collect();
                    sig.push_str(&format!("({})", ps.join(", ")));
                }
                if let Some(r) = &f.ret {
                    ret_ty = Some(Ty::from_ref(r));
                    sig.push_str(&format!(" {}", type_text(r)));
                }
                if f.nude.is_some() {
                    mode = "nude";
                    sig.push_str(" \"nude\"");
                } else if f.thin.is_some() {
                    mode = "thin";
                    sig.push_str(" \"thin\"");
                }
                facts = match mode {
                    "nude" => docs::NUDE,
                    "thin" => docs::THIN,
                    _ => docs::PLAIN_FN,
                }
                .to_string();
                if f.params.is_empty() && f.ret.is_none() && mode.is_empty() {
                    facts.push_str(" Takes no arguments and returns nothing.");
                }
                (SymKind::Fn, sig)
            }
            DeclKind::Asm(a) => {
                params = a
                    .params
                    .iter()
                    .map(|p| Param {
                        name: p.name.name.clone(),
                        ty: p.ty.as_ref().map(type_text),
                        ty_val: p.ty.as_ref().map(Ty::from_ref),
                    })
                    .collect();
                let sig = if a.params.is_empty() {
                    format!("{name} asm")
                } else {
                    let ps: Vec<String> = params
                        .iter()
                        .map(|p| match &p.ty {
                            Some(t) => format!("{}: {t}", p.name),
                            None => p.name.clone(),
                        })
                        .collect();
                    format!("{name} asm({})", ps.join(", "))
                };
                // the body as written, for the hover
                let text: String = index
                    .chars()
                    .get(full_range.0..full_range.1)
                    .map(|c| c.iter().collect())
                    .unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let shown = lines
                    .iter()
                    .take(16)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n");
                let more = if lines.len() > 16 { "\n  ..." } else { "" };
                facts = format!(
                    "compile-time asm function; `{name}!` expands to this at each call.\n\n```oak\n{shown}{more}\n```"
                );
                (SymKind::Asm, sig)
            }
        };
        out.push(Symbol {
            doc: doc_above(index, index.position(full_range.0).line),
            name,
            kind,
            name_range,
            full_range,
            signature,
            value,
            params,
            layout,
            struct_layout,
            fields,
            members,
            ty,
            ret_ty,
            size,
            len,
            facts,
        });
    }
    out
}

/// Source-like text of a type: `u8`, `[n u8]` for arrays, `ptr u8` for pointers.
fn type_text(t: &lang::TypeRef) -> String {
    let elem = |t: &lang::TypeRef| match (&t.sig, &t.pointee) {
        (Some(s), _) => sig_text(s),
        (None, Some(p)) => format!("ptr {}", type_text(p)),
        _ => t.name.name.clone(),
    };
    match &t.len {
        Some(n) => format!("[{} {}]", n.raw_content(), elem(t)),
        None => elem(t),
    }
}

/// `fn(A, B) R`
fn sig_text(s: &lang::FnSig) -> String {
    let params: Vec<_> = s.params.iter().map(type_text).collect();
    match &s.ret {
        Some(r) => format!("fn({}) {}", params.join(", "), type_text(r)),
        None => format!("fn({})", params.join(", ")),
    }
}

/// Contiguous `///` doc lines directly above `line`. Plain `//` comments
/// (often commented-out code) are not documentation.
fn doc_above(index: &LineIndex, line: u32) -> String {
    let mut lines = Vec::new();
    let mut l = line;
    while l > 0 {
        l -= 1;
        let t = index.line_text(l);
        let t = t.trim();
        // `////…` is a plain comment (a separator), not a doc line
        match t.strip_prefix("///").filter(|r| !r.starts_with('/')) {
            Some(rest) => lines.push(rest.trim().to_string()),
            None => break,
        }
    }
    lines.reverse();
    lines.join("\n")
}

/// What a name under the cursor refers to.
pub enum Target<'a> {
    Symbol(&'a FileData, &'a Symbol),
    /// a `let`, parameter or loop variable: where it is bound, ready-made hover
    Local(Binding, String),
    /// a field: where it is declared, and its hover text
    Field(&'a FileData, CharRange, String),
    Register(String),
    Mnemonic(&'static ash_asm::InstructionInfo),
    /// keywords, builtin types and functions, properties: ready-made markdown
    Doc(String),
}

/// How a name is being used, which decides what it may resolve to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    /// `name!`
    Macro,
    /// `@name`
    Address,
    Plain,
}

/// The token at (or ending at) char index `at`. A cursor between a name and
/// the punctuation after it (`S|.f`) is on the name.
pub fn token_at(toks: &[Tok], at: usize) -> Option<usize> {
    let hit = |t: &Tok, inclusive: bool| {
        let (s, e) = (t.span.start.index, t.span.end.index);
        s <= at && (at < e || (inclusive && at == e))
    };
    let real = |t: &Tok| !matches!(t.kind, TokKind::Eof | TokKind::Newline);
    let word = |t: &Tok| matches!(t.kind, TokKind::Ident(_) | TokKind::Reg(_));
    // tokens are in order and don't overlap: only those from `lo` to `hi`
    // can hold `at`
    let hi = toks.partition_point(|t| t.span.start.index <= at);
    let lo = toks[..hi].partition_point(|t| t.span.end.index < at);
    let exact = (lo..hi).find(|&i| real(&toks[i]) && hit(&toks[i], false));
    if let Some(i) = exact {
        // `at` is the first char of a punctuation token that directly follows a name
        let punct = !matches!(
            toks[i].kind,
            TokKind::Ident(_) | TokKind::Reg(_) | TokKind::Int(_) | TokKind::Str(_)
        ) && !matches!(
            toks[i].kind,
            TokKind::Fn
                | TokKind::Const
                | TokKind::Asm
                | TokKind::If
                | TokKind::Else
                | TokKind::Static
                | TokKind::Union
                | TokKind::Struct
        );
        if punct
            && toks[i].span.start.index == at
            && i > 0
            && word(&toks[i - 1])
            && toks[i - 1].span.end.index == at
        {
            return Some(i - 1);
        }
        return Some(i);
    }
    (lo..hi).find(|&i| real(&toks[i]) && hit(&toks[i], true))
}

fn tok_range(t: &Tok) -> CharRange {
    (t.span.start.index, t.span.end.index)
}

/// Resolve the token at `at` in `file`, looking through `others` (the
/// implicitly imported files) for declarations. Returns the target and the
/// char range of the token.
pub fn resolve<'a>(
    file: &'a FileData,
    others: &'a [FileData],
    at: usize,
) -> Option<(Target<'a>, CharRange)> {
    resolve_in(&Infer::new(Env::new(file, others)), at)
}

/// [`resolve`] with the typing state of the file already built, so that
/// many lookups in one request share it.
pub fn resolve_in<'a>(inf: &Infer<'a>, at: usize) -> Option<(Target<'a>, CharRange)> {
    let env = inf.env;
    let file = env.file;
    let ti = token_at(&file.toks, at)?;
    let tok = &file.toks[ti];
    let range = tok_range(tok);
    match &tok.kind {
        // `$size` after a dot is a compile-time property, not a register
        TokKind::Reg(name)
            if !name.is_empty()
                && ti > 0
                && file.toks[ti - 1].kind == TokKind::Dot
                && file.toks[ti - 1].span.end.index == tok.span.start.index =>
        {
            let base = inf.chain_before_dot(ti - 1)?;
            Some((Target::Doc(prop_hover(&env, &base, name)?), range))
        }
        TokKind::Reg(name) => Some((Target::Register(name.clone()), range)),
        TokKind::Str(s) if s == "nude" && ti > 0 && file.toks[ti - 1].kind == TokKind::Fn => {
            Some((Target::Doc(docs::keyword("nude")?), range))
        }
        TokKind::Str(s) if s == "thin" && ti > 0 && file.toks[ti - 1].kind == TokKind::Fn => {
            Some((Target::Doc(docs::keyword("thin")?), range))
        }
        kind @ (TokKind::Fn
        | TokKind::Const
        | TokKind::Asm
        | TokKind::If
        | TokKind::Else
        | TokKind::Static
        | TokKind::Struct
        | TokKind::Union) => {
            let prev = ti.checked_sub(1).map(|i| &file.toks[i].kind);
            let next = file.toks.get(ti + 1).map(|t| &t.kind);
            let word = match kind {
                TokKind::Fn => "fn",
                // `const` starting `const if` or `const for`
                TokKind::Const if next == Some(&TokKind::If) => "const if",
                TokKind::Const if matches!(next, Some(TokKind::Ident(n)) if n == "for") => {
                    "const for"
                }
                TokKind::Const => "const",
                TokKind::Asm => "asm",
                TokKind::If if prev == Some(&TokKind::Const) => "const if",
                TokKind::If => "if",
                TokKind::Else => "else",
                TokKind::Static => "static",
                TokKind::Struct => "struct",
                _ => "union",
            };
            Some((Target::Doc(docs::keyword(word)?), range))
        }
        TokKind::Ident(name) => Some((resolve_ident(&env, inf, ti, name, range)?, range)),
        _ => None,
    }
}

fn resolve_ident<'a>(
    env: &Env<'a>,
    inf: &Infer<'a>,
    ti: usize,
    name: &str,
    range: CharRange,
) -> Option<Target<'a>> {
    let file = env.file;
    let toks = &file.toks;
    let tok = &toks[ti];
    let next = toks.get(ti + 1);
    let prev = ti.checked_sub(1).map(|i| &toks[i]);
    let usage = if next
        .is_some_and(|n| n.kind == TokKind::Bang && n.span.start.index == tok.span.end.index)
    {
        Use::Macro
    } else if prev
        .is_some_and(|p| p.kind == TokKind::At && p.span.end.index == tok.span.start.index)
    {
        Use::Address
    } else {
        Use::Plain
    };
    // where a local, parameter or loop variable is bound
    if let Some(b) = inf.binding_at_decl(range) {
        return Some(Target::Local(b.clone(), local_hover(env, b)));
    }
    // a field name (`v.len`) is not a declaration reference
    if prev.is_some_and(|p| p.kind == TokKind::Dot) {
        return resolve_member(env, inf, ti, name);
    }
    // a field name at its declaration inside a struct or union
    for (fi, f) in env.files() {
        for (si, s) in f.symbols.iter().enumerate() {
            if let Some((n, _)) = s.fields.iter().find(|(_, r)| *r == range) {
                return Some(Target::Field(f, range, member_hover(env, (fi, si), n)));
            }
        }
    }
    // `loop`, `for` and `break` at the start of a statement
    if usage == Use::Plain
        && matches!(
            name,
            "loop" | "while" | "for" | "break" | "continue" | "return" | "match" | "let"
        )
        && prev.is_none_or(|p| {
            matches!(
                p.kind,
                TokKind::Newline
                    | TokKind::Semi
                    | TokKind::LBrace
                    | TokKind::FatArrow
                    | TokKind::Const
            )
        })
    {
        let word = match prev {
            Some(p) if p.kind == TokKind::Const && name == "for" => "const for",
            _ => name,
        };
        return Some(Target::Doc(docs::keyword(word)?));
    }
    // `as` between an operand and a type
    if usage == Use::Plain
        && name == "as"
        && prev
            .is_some_and(|p| !matches!(p.kind, TokKind::Newline | TokKind::Semi | TokKind::LBrace))
        && next.is_some_and(|n| matches!(n.kind, TokKind::Ident(_)))
    {
        return Some(Target::Doc(docs::keyword(name)?));
    }
    // `deref` in front of an operand
    if usage == Use::Plain
        && name == "deref"
        && next.is_some_and(|n| {
            !matches!(
                n.kind,
                TokKind::Assign
                    | TokKind::LBracket
                    | TokKind::Dot
                    | TokKind::LParen
                    | TokKind::Bang
            )
        })
    {
        return Some(Target::Doc(docs::keyword(name)?));
    }
    if usage == Use::Plain {
        // a local shadows declarations
        if let Some(b) = inf.local(name, ti) {
            return Some(Target::Local(b.clone(), local_hover(env, b)));
        }
    }
    let want = |s: &Symbol| match usage {
        Use::Macro => s.kind == SymKind::Asm,
        Use::Address => s.kind == SymKind::Static,
        Use::Plain => true,
    };
    for (_, f) in env.files() {
        if let Some(s) = f.symbols.iter().find(|s| s.name == name && want(s)) {
            return Some(Target::Symbol(f, s));
        }
    }
    if usage == Use::Macro
        && let Some(md) = docs::section_macro(name)
    {
        return Some(Target::Doc(md));
    }
    if usage == Use::Plain {
        if name == "_" {
            return Some(Target::Doc(docs::keyword("_")?));
        }
        if name == "null" {
            return Some(Target::Doc(docs::keyword("null")?));
        }
        if let Some(md) = docs::builtin(name).or_else(|| docs::type_name(name)) {
            return Some(Target::Doc(md));
        }
        let lower = name.to_ascii_lowercase();
        if let Some(i) = ash_asm::INSTRUCTIONS.iter().find(|i| i.mnemonic == lower) {
            return Some(Target::Mnemonic(i));
        }
    }
    None
}

/// The member after a dot: a field of a literal, or of the chain's type.
fn resolve_member<'a>(env: &Env<'a>, inf: &Infer<'a>, ti: usize, name: &str) -> Option<Target<'a>> {
    let toks = &env.file.toks;
    // `.field = v` in a literal
    if let Some(lit) = crate::infer::literal_at(toks, ti - 1) {
        let id = env.type_sym(&lit.ty)?;
        let (_, r) = env.sym(id).fields.iter().find(|(n, _)| n == name)?;
        return Some(Target::Field(
            env.file_at(id.0),
            *r,
            member_hover(env, id, name),
        ));
    }
    let base = inf.chain_before_dot(ti - 1)?;
    // hover and definition are lenient: they follow `P.f` through a static pointer
    let base = Typed {
        no_dot: false,
        ..base
    };
    let t = inf.cx().field(&base, name);
    let Origin::Member { file, sym, field } = t.origin else {
        return None;
    };
    let f = env.file_at(file);
    let (_, r) = env
        .sym((file, sym))
        .fields
        .iter()
        .find(|(n, _)| *n == field)?;
    let mut md = member_hover(env, (file, sym), &field);
    // the type of the whole chain, `A[i].f`
    if let Some(start) = crate::infer::chain_start(toks, &inf.pair, ti - 1) {
        let text = env
            .file
            .text((tok_range(&toks[start]).0, tok_range(&toks[ti]).1));
        let ty = match &t.ty {
            Ty::Bits(u, f) => match env
                .sym(env.type_sym(u)?)
                .layout
                .as_ref()
                .and_then(|l| l.fields.iter().find(|x| &x.name == f))
            {
                Some(x) => format!(
                    "{u}.{f} ({} bit{})",
                    x.width,
                    if x.width == 1 { "" } else { "s" }
                ),
                None => format!("{u}.{f}"),
            },
            Ty::Member(o, m) => format!("{o}.{m}"),
            ty => ty.to_string(),
        };
        md.push_str(&format!(
            "\n\n`{}`: `{ty}`",
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
    }
    Some(Target::Field(f, *r, md))
}

/// Hover text for the field `field` of the struct or union `id`.
fn member_hover(env: &Env, id: (usize, usize), field: &str) -> String {
    let s = env.sym(id);
    let mut md = match s.kind {
        SymKind::Struct => {
            match s
                .struct_layout
                .as_ref()
                .and_then(|l| l.fields.iter().find(|m| m.name == field))
            {
                Some(m) => docs::field_hover(&s.name, m),
                None => {
                    let ty = s
                        .members
                        .iter()
                        .find(|m| m.name == field)
                        .map_or(Ty::Unknown, |m| m.ty.clone());
                    docs::block(
                        &format!("{}.{field}: {ty}", s.name),
                        &format!("field of struct `{}`", s.name),
                    )
                }
            }
        }
        _ => s
            .layout
            .as_ref()
            .and_then(|l| docs::union_property(&s.name, l, &[field.to_string()]))
            .unwrap_or_else(|| {
                docs::block(
                    &format!("{}.{field}", s.name),
                    &format!("bit-field of union `{}`", s.name),
                )
            }),
    };
    if let Some(m) = s.members.iter().find(|m| m.name == field)
        && !m.doc.is_empty()
    {
        md.push_str("\n\n");
        md.push_str(&m.doc);
    }
    md
}

/// Hover for `base.$prop`: a compile-time property.
fn prop_hover(env: &Env, base: &Typed, prop: &str) -> Option<String> {
    let p = format!("${prop}");
    match &base.ty {
        Ty::TypeName(n) => match n.as_str() {
            "u8" | "u16" | "u32" | "ptr" if prop == "size" => {
                let v = match n.as_str() {
                    "u8" => 1,
                    "u16" => 2,
                    _ => 4,
                };
                Some(docs::block(
                    &format!("{n}.$size = {v}"),
                    "size in bytes, known at compile time",
                ))
            }
            _ => {
                let s = env.sym(env.type_sym(n)?);
                if s.kind == SymKind::Struct {
                    docs::struct_property(n, s.struct_layout.as_ref()?, &[p])
                } else {
                    docs::union_property(n, s.layout.as_ref()?, &[p])
                }
            }
        },
        Ty::Member(o, f) => {
            let s = env.sym(env.type_sym(o)?);
            if s.kind == SymKind::Struct {
                let path: Vec<&str> = f.split('.').collect();
                docs::member_property(&env.file.analysis.member(o, &path)?, &p)
            } else {
                docs::union_property(o, s.layout.as_ref()?, &[f.clone(), p])
            }
        }
        Ty::Str if prop == "len" => Some(docs::block(
            "\"...\".$len",
            "length in bytes of the string, known at compile time",
        )),
        _ => {
            // a static: `NAME.$size`, `NAME.$len`
            let Origin::Sym(fi, si) = base.origin else {
                return None;
            };
            let s = env.sym((fi, si));
            if s.kind != SymKind::Static {
                return None;
            }
            match prop {
                "size" => Some(docs::block(
                    &match s.size {
                        Some(n) => format!("{}.$size = {n}", s.name),
                        None => format!("{}.$size", s.name),
                    },
                    "size in bytes, known at compile time",
                )),
                "len" if s.len.is_some() => Some(docs::block(
                    &format!("{}.$len = {}", s.name, s.len?),
                    "element count of the array, known at compile time",
                )),
                _ => None,
            }
        }
    }
}

/// Hover text for a local, a parameter or a loop variable.
pub fn local_hover(env: &Env, b: &Binding) -> String {
    let ty = &b.ty;
    match b.kind {
        BindKind::For | BindKind::ConstFor => {
            let range = b.header.clone().unwrap_or_default();
            let what = if b.kind == BindKind::ConstFor {
                "the variable of a `const for` loop: a compile-time int, the loop body is unrolled once per value."
            } else {
                "the variable of a `for` loop: a runtime counter, the bound is re-evaluated each pass."
            };
            format!("```oak\n{}: int ({range})\n```\n\n{what}", b.name)
        }
        BindKind::Param | BindKind::Let => {
            let head = if b.kind == BindKind::Param {
                match ty {
                    Ty::Unknown => format!("{}: any", b.name),
                    _ => format!("{}: {ty}", b.name),
                }
            } else {
                format!("let {}: {ty}", b.name)
            };
            let mut text = String::new();
            let how = if b.kind == BindKind::Param {
                format!("parameter of `{}`", b.owner.as_deref().unwrap_or("the fn"))
            } else if b.annotated {
                "a local; the annotation fixes its type".to_string()
            } else {
                "a local; its type is inferred from the initializer".to_string()
            };
            let decl_of = |ty: &Ty| env.type_decl_of(ty).map(|id| env.sym(id));
            match ty {
                Ty::Named(n) if decl_of(ty).is_some_and(|s| s.kind == SymKind::Struct) => {
                    let size = env.size_align(ty).map_or(String::new(), |(s, _)| format!("{s} bytes, "));
                    if b.kind == BindKind::Param {
                        text.push_str(&format!(
                            "{how}: a struct passed by value, {size}the callee works on its own copy. `&{}` is the address of that copy.",
                            b.name
                        ));
                    } else {
                        text.push_str(&format!(
                            "{how}: a `{n}` struct value, a copy of {size}in this fn's stack frame (`&{}` is its address). Assigning or passing it copies.",
                            b.name
                        ));
                    }
                }
                Ty::Named(n) if decl_of(ty).is_some() => {
                    let bits = env.size_align(ty).map_or(String::new(), |(s, _)| format!(" of {} bits", s * 8));
                    text.push_str(&format!(
                        "{how}: a word{bits} of union `{n}` in a 4-byte slot in this fn's stack frame; `{}.field` reads and writes a bit-field.",
                        b.name
                    ));
                }
                Ty::Ptr(p) => {
                    let p = match &**p {
                        Ty::Array(e, _) => e,
                        p => p,
                    };
                    let size = env
                        .size_align(p)
                        .map_or(String::new(), |(s, _)| format!(" of {s} bytes"));
                    text.push_str(&format!(
                        "{how}: a pointer in a 4-byte slot in this fn's stack frame, to a `{p}`{size}. A pointer, not a copy: `{0}[i]`, `{0}.field`, `deref {0}` and `{0} + n` go through it, scaled by the pointee.",
                        b.name
                    ));
                }
                Ty::Fn(..) => text.push_str(&format!(
                    "{how}: a fn pointer in a 4-byte slot in this fn's stack frame; call it with `{}(args)`.",
                    b.name
                )),
                _ => text.push_str(&format!(
                    "{how}: a 4-byte slot in this fn's stack frame."
                )),
            }
            format!("```oak\n{head}\n```\n\n{text}")
        }
    }
}

/// The type the token `ti` stands for, for goto-type-definition: the type of
/// a name, of the chain ending in a field, of a local at its binding.
fn type_of_token(env: &Env, inf: &Infer, ti: usize) -> Option<Ty> {
    let file = env.file;
    let toks = &file.toks;
    let TokKind::Ident(name) = &toks.get(ti)?.kind else {
        return None;
    };
    let range = tok_range(&toks[ti]);
    if let Some(b) = inf.binding_at_decl(range) {
        return Some(b.ty.clone());
    }
    // a field at its declaration
    for (_, f) in env.files() {
        for s in &f.symbols {
            if let Some(m) = s.members.iter().find(|m| m.range == range) {
                return Some(m.ty.clone());
            }
        }
    }
    if ti > 0 && toks[ti - 1].kind == TokKind::Dot {
        if let Some(lit) = crate::infer::literal_at(toks, ti - 1) {
            let id = env.type_sym(&lit.ty)?;
            let m = env.sym(id).members.iter().find(|m| &m.name == name)?;
            return Some(m.ty.clone());
        }
        let base = inf.chain_before_dot(ti - 1)?;
        let base = Typed {
            no_dot: false,
            ..base
        };
        let t = inf.cx().field(&base, name);
        return match t.ty {
            Ty::Unknown => None,
            Ty::Member(o, f) => env.member_path(&o, &f).map(|(_, m)| m.ty.clone()),
            ty => Some(ty),
        };
    }
    let t = inf.cx().name(name, ti);
    match t.ty {
        Ty::Unknown => None,
        ty => Some(ty),
    }
}

/// The struct or union that is the type of the name or expression under the
/// cursor (through `ptr`, arrays and fn results), for goto-type-definition.
pub fn type_definition<'a>(
    file: &'a FileData,
    others: &'a [FileData],
    at: usize,
) -> Option<(&'a FileData, &'a Symbol)> {
    let env = Env::new(file, others);
    let ti = token_at(&file.toks, at)?;
    let inf = Infer::new(env);
    let ty = type_of_token(&env, &inf, ti)?;
    let id = env.type_decl_of(&ty)?;
    Some((env.file_at(id.0), env.sym(id)))
}

/// Every use of the thing under the cursor, as (file index, range), the
/// declaration included: file 0 is the open file, the others its imports.
/// Locals are matched by scope, declarations by name (not after a `.`, not
/// shadowed by a local), fields by resolving each `.name`.
pub fn references(
    file: &FileData,
    others: &[FileData],
    at: usize,
) -> Option<Vec<(usize, CharRange)>> {
    let main = Infer::new(Env::new(file, others));
    let env = main.env;
    let (target, _) = resolve_in(&main, at)?;
    let mut out = Vec::new();
    let ident_at = |f: &FileData, i: usize| match &f.toks[i].kind {
        TokKind::Ident(n) => Some(n.clone()),
        _ => None,
    };
    match target {
        Target::Local(b, _) => {
            let inf = &main;
            for i in 0..file.toks.len() {
                if ident_at(file, i).as_deref() != Some(&b.name) {
                    continue;
                }
                let r = tok_range(&file.toks[i]);
                let after_dot_or_at =
                    i > 0 && matches!(file.toks[i - 1].kind, TokKind::Dot | TokKind::At);
                let macro_use = file
                    .toks
                    .get(i + 1)
                    .is_some_and(|n| n.kind == TokKind::Bang);
                let other_decl = i != b.decl_tok && inf.binding_at_decl(r).is_some();
                if i == b.decl_tok
                    || (!after_dot_or_at
                        && !other_decl
                        && !macro_use
                        && inf.visible_has(&b.name, b.decl_tok, i))
                {
                    out.push((0, r));
                }
            }
        }
        Target::Symbol(_, s) => {
            for (fi, fd) in env.files() {
                out.extend(symbol_uses(fd, &s.name).into_iter().map(|(_, r)| (fi, r)));
            }
        }
        Target::Field(df, range, _) => {
            let name = df.text(range);
            let same = |t: Option<(Target<'_>, CharRange)>| matches!(t, Some((Target::Field(tf, tr, _), _)) if tf.uri == df.uri && tr == range);
            for (fi, fd) in env.files() {
                // built once per file, on its first `.name`
                let mut own = None;
                for i in 0..fd.toks.len() {
                    if ident_at(fd, i).as_deref() != Some(&name) {
                        continue;
                    }
                    let r = tok_range(&fd.toks[i]);
                    // the declaration, or a member access that resolves to it
                    let decl = fd.uri == df.uri && r == range;
                    let member = i > 0 && fd.toks[i - 1].kind == TokKind::Dot && {
                        let inf = if fi == 0 {
                            &main
                        } else {
                            own.get_or_insert_with(|| Infer::new(Env::new(fd, &[])))
                        };
                        same(resolve_in(inf, r.0))
                    };
                    if decl || member {
                        out.push((fi, r));
                    }
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

/// The uses of the declaration `name` in `fd`, as (token index, range): not
/// after a `.`, not a field or a local of the same name.
fn symbol_uses(fd: &FileData, name: &str) -> Vec<(usize, CharRange)> {
    let inf = Infer::new(Env::new(fd, &[]));
    let mut out = Vec::new();
    for (i, t) in fd.toks.iter().enumerate() {
        if !matches!(&t.kind, TokKind::Ident(n) if n == name) {
            continue;
        }
        let r = tok_range(t);
        if i > 0 && fd.toks[i - 1].kind == TokKind::Dot {
            continue;
        }
        if inf.binding_at_decl(r).is_some()
            || fd
                .symbols
                .iter()
                .any(|s| s.fields.iter().any(|(_, fr)| *fr == r))
            || inf.local(name, i).is_some()
        {
            continue;
        }
        out.push((i, r));
    }
    out
}

/// Can `name` be a name: one identifier, not a keyword (the parser's
/// [`lang::RESERVED`] or a word the lexer makes a token of, like `fn`) and not
/// a builtin type. `report` and `null` are names to the parser.
pub fn valid_name(name: &str) -> bool {
    let mut diags = Vec::new();
    let toks = lang::lex(&Source::new("", name), &mut diags);
    let mut words = toks
        .iter()
        .filter(|t| !matches!(t.kind, TokKind::Newline | TokKind::Eof));
    let one_ident = matches!(words.next(), Some(t) if t.kind == TokKind::Ident(name.to_string()))
        && words.next().is_none();
    diags.is_empty()
        && one_ident
        && !lang::RESERVED.contains(&name)
        && !oakc::VALUE_TYPES.contains(&name)
        && !oakc::STORAGE_TYPES.contains(&name)
        && name != "opaque"
}

/// The edits that rename what is under `at` to `new_name`, as (file, range).
/// `open` are the other open documents, each with its imports: a declaration
/// of an imported file (`core.oak`) is renamed in every one of them that
/// imports it too. `Err` when `new_name` is not a name or would collide with
/// a name visible where it lands.
pub fn rename<'a>(
    file: &'a FileData,
    others: &'a [FileData],
    open: &'a [(FileData, Vec<FileData>)],
    at: usize,
    new_name: &str,
) -> Result<Option<Vec<(&'a FileData, CharRange)>>, String> {
    if !valid_name(new_name) {
        return Err(format!("`{new_name}` is not a valid name"));
    }
    let Some((target, _)) = resolve(file, others, at) else {
        return Ok(None);
    };
    let Some(refs) = references(file, others, at) else {
        return Ok(None);
    };
    let taken = |what: &str| Err(format!("`{new_name}` is already {what}"));
    let env = Env::new(file, others);
    let global = |files: &[&FileData]| {
        files
            .iter()
            .any(|f| f.symbols.iter().any(|s| s.name == new_name))
    };
    let mut files: Vec<&FileData> = env.files().map(|(_, f)| f).collect();
    let at_file = |fi: usize| if fi == 0 { file } else { &others[fi - 1] };
    let mut out: Vec<(&'a FileData, CharRange)> =
        refs.iter().map(|&(fi, r)| (at_file(fi), r)).collect();
    match &target {
        Target::Local(b, _) => {
            let inf = Infer::new(env);
            let overlap = |o: &Binding| o.vis.0 < b.vis.1 && b.vis.0 < o.vis.1;
            if inf
                .binds
                .iter()
                .any(|o| o.name == new_name && o.decl != b.decl && overlap(o))
            {
                return taken("a local in this scope");
            }
            // a local may shadow a declaration, but not one used in its scope,
            // and a loop variable never does
            let used_in_scope = (b.vis.0..b.vis.1.min(file.toks.len()))
                .any(|i| matches!(&file.toks[i].kind, TokKind::Ident(n) if n == new_name));
            let is_loop = matches!(b.kind, BindKind::For | BindKind::ConstFor);
            if global(&files) && (used_in_scope || is_loop) {
                return taken("declared and used here");
            }
        }
        Target::Symbol(df, sym) => {
            // the open documents that see the same declaration
            let users: Vec<&(FileData, Vec<FileData>)> = open
                .iter()
                .filter(|(d, imports)| {
                    d.uri != file.uri
                        && others.iter().all(|o| o.uri != d.uri)
                        && imports.iter().any(|i| i.uri == df.uri)
                })
                .collect();
            files.extend(
                users
                    .iter()
                    .flat_map(|(d, imports)| std::iter::once(d).chain(imports)),
            );
            if global(&files) {
                return taken("declared");
            }
            for (d, _) in &users {
                out.extend(symbol_uses(d, &sym.name).into_iter().map(|(_, r)| (d, r)));
            }
            // a local of the new name would capture a use
            for f in files {
                let inf = Infer::new(Env::new(f, &[]));
                for (i, _) in symbol_uses(f, &sym.name) {
                    if inf.visible(i).iter().any(|v| v.name == new_name) {
                        return taken("a local where it is used");
                    }
                }
            }
        }
        Target::Field(df, range, _) => {
            let siblings = df.symbols.iter().find(|s| {
                s.fields.iter().any(|(_, r)| r == range)
                    || s.members.iter().any(|m| m.range == *range)
            });
            if let Some(s) = siblings
                && (s.fields.iter().any(|(n, _)| n == new_name)
                    || s.members.iter().any(|m| m.name == new_name))
            {
                return taken(&format!("a field of `{}`", s.name));
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(out))
}

pub fn operand_name(t: ash_asm::OperandType) -> String {
    use ash_asm::OperandType::*;
    match t {
        Register => "reg".into(),
        ControlRegister => "ctl".into(),
        Immediate => "imm".into(),
        Address => "addr".into(),
    }
}

/// Markdown for hovering `target`.
pub fn hover_markdown(target: &Target<'_>) -> String {
    match target {
        Target::Symbol(_, s) => {
            let mut out = format!("```oak\n{}\n```", s.signature);
            match s.value.as_ref().filter(|_| s.kind == SymKind::Const) {
                Some(oakc::Value::Int(v)) => out.push_str(&format!("\n\nvalue: `{v}` (`{v:#x}`)")),
                Some(v) => out.push_str(&format!("\n\nvalue: `{v}` ({})", v.type_name())),
                None => {}
            }
            if !s.facts.is_empty() {
                out.push_str("\n\n");
                out.push_str(&s.facts);
            }
            if !s.doc.is_empty() {
                out.push_str("\n\n");
                out.push_str(&s.doc);
            }
            out
        }
        Target::Local(_, md) | Target::Doc(md) | Target::Field(_, _, md) => md.clone(),
        Target::Register(name) => docs::register(name),
        Target::Mnemonic(i) => {
            let ops: Vec<String> = i.operands.iter().map(|o| operand_name(*o)).collect();
            format!(
                "```\n{} {}\n```\n\n{}",
                i.mnemonic,
                ops.join(", "),
                i.desc.trim()
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(name: &str) -> Url {
        Url::parse(&format!("file:///tmp/{name}")).unwrap()
    }

    const SRC: &str = "/// page size\nPAGE const = 0x1000\nTWO const int = PAGE * 2\nM static u32\n\nhalt asm(code, n: int) {\n  mov $d0, code\n  syscall\n}\n_entry fn \"nude\" {\n  halt!(1, 2)\n  asm { mov $d1, @M }\n}\n";

    #[test]
    fn symbols_and_values() {
        let f = FileData::parse(&uri("a.oak"), SRC);
        assert!(f.parse_ok);
        let names: Vec<_> = f
            .symbols
            .iter()
            .map(|s| (s.name.as_str(), s.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("PAGE", SymKind::Const),
                ("TWO", SymKind::Const),
                ("M", SymKind::Static),
                ("halt", SymKind::Asm),
                ("_entry", SymKind::Fn)
            ]
        );
        assert_eq!(
            f.symbol("PAGE").unwrap().value,
            Some(oakc::Value::Int(0x1000))
        );
        assert_eq!(f.symbol("PAGE").unwrap().doc, "page size");
        assert_eq!(
            f.symbol("TWO").unwrap().value,
            Some(oakc::Value::Int(0x2000))
        );
        assert_eq!(
            f.symbol("TWO").unwrap().signature,
            "TWO const int = PAGE * 2"
        );
        assert_eq!(f.symbol("M").unwrap().signature, "M static u32");
        assert_eq!(
            f.symbol("halt").unwrap().signature,
            "halt asm(code, n: int)"
        );
        assert_eq!(f.symbol("_entry").unwrap().signature, "_entry fn \"nude\"");
    }

    #[test]
    fn array_types() {
        let src = "N const = 4\nBuf static [N u8]\nw asm(x: [2 u32]) { }\n";
        let f = FileData::parse(&uri("b.oak"), src);
        assert_eq!(f.symbol("Buf").unwrap().signature, "Buf static [N u8]");
        assert_eq!(f.symbol("w").unwrap().signature, "w asm(x: [2 u32])");
    }

    #[test]
    fn fn_signature_and_params() {
        let src = "g fn(a: u32, b: ptr u8) u32 {\n  a\n}\nh fn {\n}\n";
        let f = FileData::parse(&uri("c.oak"), src);
        assert_eq!(
            f.symbol("g").unwrap().signature,
            "g fn(a: u32, b: ptr u8) u32"
        );
        assert_eq!(f.symbol("h").unwrap().signature, "h fn");
        let (t, _) = resolve(&f, &[], at(src, "a\n", 0)).unwrap();
        assert!(matches!(t, Target::Local(b, _) if b.name == "a" && b.kind == BindKind::Param));
    }

    fn at(src: &str, needle: &str, nth: usize) -> usize {
        let byte = src.match_indices(needle).nth(nth).unwrap().0;
        src[..byte].chars().count()
    }

    #[test]
    fn resolves_macros_addresses_params_and_mnemonics() {
        let f = FileData::parse(&uri("a.oak"), SRC);
        let kind = |pos: usize| match resolve(&f, &[], pos) {
            Some((Target::Symbol(_, s), _)) => format!("sym:{}", s.name),
            Some((Target::Local(b, _), _)) => format!("param:{}", b.name),
            Some((Target::Register(r), _)) => format!("reg:{r}"),
            Some((Target::Mnemonic(i), _)) => format!("insn:{}", i.mnemonic),
            Some((Target::Field(..), _)) => "field".into(),
            Some((Target::Doc(d), _)) => format!("doc:{}", d.lines().nth(1).unwrap_or_default()),
            None => "none".into(),
        };
        assert_eq!(kind(at(SRC, "halt!", 0) + 1), "sym:halt");
        assert_eq!(kind(at(SRC, "@M", 0) + 2), "sym:M");
        assert_eq!(kind(at(SRC, "code\n", 0)), "param:code");
        assert_eq!(kind(at(SRC, "syscall", 0) + 1), "insn:syscall");
        assert_eq!(kind(at(SRC, "$d0", 0) + 1), "reg:d0");
        assert_eq!(kind(at(SRC, "PAGE *", 0)), "sym:PAGE");
        assert_eq!(kind(at(SRC, "0x1000", 0)), "none");
    }

    #[test]
    fn hover_text() {
        let f = FileData::parse(&uri("a.oak"), SRC);
        let (t, _) = resolve(&f, &[], at(SRC, "PAGE *", 0)).unwrap();
        let md = hover_markdown(&t);
        assert!(md.contains("PAGE const = 0x1000"));
        assert!(md.contains("4096"));
        let (t, _) = resolve(&f, &[], at(SRC, "halt!", 0)).unwrap();
        assert!(hover_markdown(&t).contains("halt asm(code, n: int)"));
    }

    #[test]
    fn unions_are_symbols() {
        let f = FileData::parse(
            &uri("u.oak"),
            "Entry union(u32) {\n  base: 20\n  rest: _\n}\nHandle union(u16)\n",
        );
        assert!(f.parse_ok);
        let sigs: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| s.kind == SymKind::Union)
            .map(|s| s.signature.as_str())
            .collect();
        assert_eq!(
            sigs,
            [
                "Entry union(u32) { base: 20, rest: _ }",
                "Handle union(u16)"
            ]
        );
    }

    #[test]
    fn static_type_definition_and_address() {
        let src = "Ctx struct {\n a: u32,\n}\nE union(u32) {\n p: 4\n r: _\n}\nC static ptr Ctx\nT static [2 E]\nU static u32\nf fn {\n  T[0] = 1\n  asm { mov $s, @C }\n}\n";
        let f = FileData::parse(&uri("t.oak"), src);
        let at = |pat: &str, n: usize| src[..src.rfind(pat).unwrap()].chars().count() + n;
        let td = |i| type_definition(&f, &[], i).map(|(_, s)| s.name.clone());
        assert_eq!(td(at("@C", 1)).as_deref(), Some("Ctx"));
        assert_eq!(td(at("T[0]", 0)).as_deref(), Some("E"));
        assert!(td(src.find("U static").unwrap()).is_none());
        // `@C` resolves to the static for definition and hover
        assert!(
            matches!(resolve(&f, &[], at("@C", 1)), Some((Target::Symbol(_, s), _)) if s.name == "C")
        );
    }

    #[test]
    fn static_field_definitions() {
        let src = "usz union(u32)\nIn struct {\n  sp: usz,\n}\nPcb struct {\n  pid: usz,\n  c: In,\n  b: u8,\n}\nK static Pcb\nA static [2 Pcb]\nf fn {\n  K.pid = 0\n  K.c.sp = 1\n  A[1].b = 2\n}\n";
        let f = FileData::parse(&uri("t.oak"), src);
        let at = |pat: &str, n: usize| src[..src.rfind(pat).unwrap()].chars().count() + n;
        let def = |i| match resolve(&f, &[], i) {
            Some((Target::Field(_, r, _), _)) => Some(r.0),
            _ => None,
        };
        let decl = |pat: &str| src[..src.find(pat).unwrap()].chars().count();
        assert_eq!(def(at("K.pid", 2)), Some(decl("pid:")));
        assert_eq!(def(at("K.c.sp", 2)), Some(decl("c:")));
        assert_eq!(def(at("K.c.sp", 4)), Some(decl("sp:")));
        assert_eq!(def(at("A[1].b", 5)), Some(decl("b:")));
        let td = |i| type_definition(&f, &[], i).map(|(_, s)| s.name.clone());
        assert_eq!(td(at("K.pid", 2)).as_deref(), Some("usz"));
        assert_eq!(td(at("K.c.sp", 2)).as_deref(), Some("In"));
        assert_eq!(td(at("K.c.sp", 4)).as_deref(), Some("usz"));
        assert_eq!(td(at("A[1].b", 5)), None);
        assert!(
            hover_markdown(&resolve(&f, &[], at("K.pid", 2)).unwrap().0).contains("Pcb.pid: usz")
        );
    }

    /// the shapes of the kernel's `core.oak`/`os.oak` (a pcb struct whose fields
    /// are unions of another file), as a fixture instead of the live files
    #[test]
    fn static_field_definitions_across_core_and_os() {
        let core = "usz union(u32)\nContext struct {\n  flags: usz,\n  sp: usz,\n}\nProcessControlBlock struct(512) {\n  pid: usz,\n  status: u8,\n  context: Context,\n  kstack: ptr opaque,\n}\n";
        let os = "KERNEL_PCB static ProcessControlBlock\nuse_pcb fn {\n  KERNEL_PCB.pid = 0\n  KERNEL_PCB.context.sp = 0\n}\n";
        let u = |n: &str| Url::parse(&format!("file:///tmp/os/{n}")).unwrap();
        let c = FileData::parse(&u("core.oak"), core);
        let others = [c];
        let f = FileData::parse_with(&u("os.oak"), os, &others);
        let at = |pat: &str, n: usize| os[..os.find(pat).unwrap()].chars().count() + n;
        let Some((Target::Field(df, r, _), _)) = resolve(&f, &others, at("KERNEL_PCB.pid", 12))
        else {
            panic!("no field");
        };
        assert_eq!(df.uri, u("core.oak"));
        assert_eq!(
            &core.chars().skip(r.0).take(r.1 - r.0).collect::<String>(),
            "pid"
        );
        let (tf, t) = type_definition(&f, &others, at("KERNEL_PCB.pid", 12)).unwrap();
        assert_eq!((tf.uri.clone(), t.name.as_str()), (u("core.oak"), "usz"));
        // `.context.sp`: `sp` is a field of `Context`
        let i = at("KERNEL_PCB.context.sp", 19);
        let Some((Target::Field(_, r, _), _)) = resolve(&f, &others, i) else {
            panic!("no nested field");
        };
        assert_eq!(
            &core.chars().skip(r.0).take(r.1 - r.0).collect::<String>(),
            "sp"
        );
    }

    const STRUCT_SRC: &str = "usz union(u32)\nPcb struct {\n  a: u8,\n  b: usz,\n  c: [3 u16],\n}\nP static [2 Pcb]\nS const = Pcb.b.$offset\n";

    #[test]
    fn structs_are_symbols_with_layout() {
        let f = FileData::parse(&uri("s.oak"), STRUCT_SRC);
        assert!(f.parse_ok);
        let s = f.symbols.iter().find(|s| s.name == "Pcb").unwrap();
        assert_eq!(s.kind, SymKind::Struct);
        assert_eq!(s.signature, "Pcb struct { a: u8, b: usz, c: [3 u16] }");
        let l = s.struct_layout.as_ref().unwrap();
        let offs: Vec<_> = l.fields.iter().map(|f| (f.offset, f.size)).collect();
        // a at 0, b aligned to 4, c at 8 (6 bytes); padded to 16
        assert_eq!(offs, [(0, 1), (4, 4), (8, 6)]);
        assert_eq!((l.size, l.align), (16, 4));
        assert_eq!(s.fields.len(), 3);
    }

    #[test]
    fn static_property_hovers() {
        let src = "buf static [8 u8]\nn static u32\nX const = buf.$size + n.$size + u8.$size + buf.$len\nasm_use fn {\n  asm { mov $d0, buf.$size }\n}\n";
        let f = FileData::parse(&uri("p.oak"), src);
        let hover = |pat: &str, off: usize| {
            let at = src[..src.find(pat).unwrap()].chars().count() + off;
            hover_markdown(&resolve(&f, &[], at).unwrap().0)
        };
        assert!(hover("buf.$size", 6).contains("buf.$size"));
        assert!(hover("buf.$len", 6).contains("element count"));
        assert!(hover("u8.$size", 4).contains("u8.$size"));
        // a register is still a register
        assert!(hover("$d0", 1).contains("d0"));
    }

    #[test]
    fn struct_property_hovers() {
        let f = FileData::parse(&uri("s.oak"), STRUCT_SRC);
        let hover = |needle: &str, off: usize| {
            let (t, _) = resolve(&f, &[], at(STRUCT_SRC, needle, 0) + off).unwrap();
            hover_markdown(&t)
        };
        assert!(hover("Pcb.b.$offset", 8).contains("Pcb.b.$offset = 4"));
        assert!(hover("Pcb.b.$offset", 4).contains("Pcb.b: usz"));
        assert!(hover("struct", 1).contains("Name struct"));
        let want = "size: 32 bits, offset: 32 bits (byte 4), align: 32 bits";
        assert!(hover("Pcb.b.$offset", 4).contains(want));
        // at the declaration
        assert!(hover("b: usz", 0).contains(want));
        assert!(
            hover("c: [3", 0).contains("size: 48 bits, offset: 64 bits (byte 8), align: 16 bits")
        );
    }

    #[test]
    fn sized_struct_size_is_padded() {
        let src = "usz union(u32)\nBig struct(512) {\n  a: usz\n}\nX const = Big.$size\n";
        let f = FileData::parse(&uri("b.oak"), src);
        let (t, _) = resolve(&f, &[], at(src, "Big.$size", 0) + 5).unwrap();
        assert!(hover_markdown(&t).contains("Big.$size = 64"));
    }

    #[test]
    fn let_type_of_a_call_is_the_return_type() {
        let src = "Ctx struct {\n  a: u32\n}\nf fn(a: u32) u32 {\n  return a\n}\nmk fn() ptr Ctx {\n  return 0\n}\nn fn {\n}\n_entry fn {\n  let x = f(1)\n  let y = mk()\n  let z = n()\n}\n";
        let file = FileData::parse(&uri("c.oak"), src);
        let hover = |name: &str| {
            let (t, _) =
                resolve(&file, &[], src.find(&format!("let {name} =")).unwrap() + 4).unwrap();
            hover_markdown(&t)
        };
        assert!(hover("x").contains("let x: u32"));
        assert!(hover("y").contains("let y: ptr Ctx"));
        assert!(hover("z").contains("let z: u32"));
    }

    const DOC: &str = "Entry union(u32) {\n  perms: 4\n  rest: _\n}\nM static u32\n_entry fn \"nude\" {\n  M = Entry.perms.$mask\n  if 1 { asm { mov $d0, $cdir\n report $d0 \"boom\" } } else { asm { syscall } }\n}\nr asm(a: u8, b: ctl) { }\n";

    fn hover_at(needle: &str, nth: usize, off: usize) -> String {
        let f = FileData::parse(&uri("h.oak"), DOC);
        let (t, _) = resolve(&f, &[], at(DOC, needle, nth) + off)
            .unwrap_or_else(|| panic!("no hover for {needle}"));
        hover_markdown(&t)
    }

    #[test]
    fn hover_section_macros_and_static_align() {
        let src = "PAGE_SIZE const = 4096\nT static align(PAGE_SIZE) [1024 u32]\nf fn {\n  let a = TEXT_START!\n}\n";
        let f = FileData::parse(&uri("k.oak"), src);
        let at = src.find("TEXT_START").unwrap() + 2;
        let (t, _) = resolve(&f, &[], at).unwrap();
        let md = hover_markdown(&t);
        assert!(md.contains("TEXT_START!") && md.contains("`.text`"), "{md}");
        let at = src.find("T static").unwrap();
        let (t, _) = resolve(&f, &[], at).unwrap();
        let md = hover_markdown(&t);
        assert!(md.contains("static align(PAGE_SIZE) [1024 u32]"), "{md}");
    }

    #[test]
    fn hover_builtins() {
        let md = hover_at("report", 0, 2);
        assert!(
            md.contains("report [value ...]") && md.contains("never returns"),
            "{md}"
        );
    }

    #[test]
    fn hover_literal_field() {
        let src = "Entry union(u32) {\n  perms: 4\n  rest: _\n}\nT static [2 Entry]\n_entry fn {\n  T[0] = {: Entry\n    .perms = Entry.rest.$max,\n  }\n}\n";
        let f = FileData::parse(&uri("h"), src);
        let at = src.find(".perms").unwrap() + 2;
        let (t, _) = resolve(&f, &[], at).unwrap();
        assert!(hover_markdown(&t).contains("Entry.perms (4 bits)"));
        // an access inside a value is still a union property
        let at = src.find("rest.$max").unwrap() + 6;
        let (t, _) = resolve(&f, &[], at).unwrap();
        assert!(hover_markdown(&t).contains("Entry.rest.$max"));
    }

    #[test]
    fn let_hover() {
        let src = "f fn {\n  let x = 1\n  {\n    x += 1\n  }\n}\ng fn {\n  x += 1\n}\n";
        let f = FileData::parse(&uri("l.oak"), src);
        let hover = |at_: usize| resolve(&f, &[], at_).map(|(t, _)| hover_markdown(&t));
        // the keyword, the name at its `let` and a use in a nested block
        assert!(
            hover(src.find("let").unwrap() + 1)
                .unwrap()
                .contains("4-byte stack slot")
        );
        assert!(
            hover(src.find("x =").unwrap())
                .unwrap()
                .contains("stack frame")
        );
        assert!(
            hover(src.find("x +=").unwrap())
                .unwrap()
                .contains("stack frame")
        );
        // out of scope in another fn
        let last = src.rfind("x +=").unwrap();
        assert!(hover(last).is_none_or(|m| !m.contains("stack frame")));
    }

    #[test]
    fn let_annotation_hover() {
        let src = "E union(u32) {\n  base: 20\n  _: 12\n}\nT static [4 E]\nf fn(i: u32) {\n  let p: ptr [4 E] = i << 2\n  let e: E = T[i]\n  let u: usz = 1\n  let q = p\n}\n";
        let f = FileData::parse(&uri("a.oak"), src);
        let hover = |name: &str| {
            let (t, _) = resolve(&f, &[], src.find(&format!("let {name}")).unwrap() + 4).unwrap();
            hover_markdown(&t)
        };
        assert!(hover("p").contains("let p: ptr [4 E]"), "{}", hover("p"));
        assert!(hover("e").contains("let e: E"));
        assert!(hover("u").contains("let u: usz"));
        // the pointee of an annotated pointer flows to the locals that copy it
        assert!(hover("q").contains("let q: ptr [4 E]"), "{}", hover("q"));
    }

    #[test]
    fn let_type_hover() {
        let src = "Ctx struct {\n  a: u32\n}\nP static ptr Ctx\nW static u32\nN const = 4\nf fn {\n  let a = 1\n  let b = $d0\n  let c = P\n  let d = c\n  let e = deref d\n  let g = @W\n  let h = N\n  let i = W + 1\n  let j = deref W\n  let k = c - d\n  let m = c + 1\n  let n = 2 + c\n  let q = {:Ctx .a = 1}\n  let o = c & 1\n  let t = ~a\n  let v = c << 2\n  d += a\n}\n";
        let f = FileData::parse(&uri("t.oak"), src);
        let hover = |at_: usize| {
            let (t, _) = resolve(&f, &[], at_).unwrap();
            hover_markdown(&t)
        };
        let ty = |name: &str| hover(src.find(&format!("let {name} =")).unwrap() + 4);
        assert!(ty("a").contains("let a: int"));
        assert!(ty("b").contains("let b: register"));
        assert!(ty("c").contains("let c: ptr Ctx"));
        assert!(ty("d").contains("let d: ptr Ctx"));
        assert!(ty("e").contains("let e: Ctx"));
        assert!(ty("g").contains("let g: ptr u32"));
        assert!(ty("h").contains("let h: int"));
        assert!(ty("i").contains("let i: u32"));
        assert!(ty("k").contains("let k: int"));
        assert!(ty("m").contains("let m: ptr Ctx"));
        assert!(ty("n").contains("let n: ptr Ctx"));
        assert!(ty("j").contains("let j: u32"));
        assert!(ty("q").contains("let q: Ctx"));
        assert!(ty("o").contains("let o: u32"));
        assert!(ty("t").contains("let t: u32"));
        assert!(ty("v").contains("let v: u32"));
        // a later use of the local
        assert!(hover(src.find("d += a").unwrap()).contains("let d: ptr Ctx"));
    }

    #[test]
    fn struct_locals_hover_as_their_type() {
        let src = "Ctx struct {\n  a: u32\n  b: u32\n}\nG static Ctx\nA static [2 Ctx]\nP static ptr Ctx\nmk fn() Ctx {\n  return G\n}\nf fn {\n  let c = G\n  let d = A[1]\n  let e = deref P\n  let g = mk()\n  let h = c\n}\n";
        let f = FileData::parse(&uri("t.oak"), src);
        for n in ["c", "d", "e", "g", "h"] {
            let (t, _) = resolve(&f, &[], src.find(&format!("let {n} =")).unwrap() + 4).unwrap();
            let md = hover_markdown(&t);
            assert!(md.contains(&format!("let {n}: Ctx")), "{n}: {md}");
            assert!(md.contains("a copy of 8 bytes"), "{n}: {md}");
        }
    }

    #[test]
    fn literal_definitions() {
        let src = "Entry union(u32) {\n  perms: 4\n  rest: _\n}\nT static [2 Entry]\n_entry fn {\n  T[0] = {: Entry\n    .perms = 1,\n  }\n  X const = Entry.rest.$max\n}\n";
        let f = FileData::parse(&uri("d"), src);
        let decl = src.find("perms").unwrap();
        // the field in the literal
        let (t, _) = resolve(&f, &[], src.find(".perms").unwrap() + 2).unwrap();
        let Target::Field(_, r, _) = t else {
            panic!("not a field")
        };
        assert_eq!(r.0, decl);
        // `Union.field`
        let (t, _) = resolve(&f, &[], src.find("Entry.rest").unwrap() + 8).unwrap();
        assert!(matches!(t, Target::Field(..)));
        // the type annotation
        let (t, _) = resolve(&f, &[], src.find("{: Entry").unwrap() + 4).unwrap();
        let Target::Symbol(_, s) = t else {
            panic!("not a symbol")
        };
        assert_eq!(s.name, "Entry");
    }

    #[test]
    fn hover_for_variable_range_and_runtime_forms() {
        let src = "T static [4 u32]\n_entry fn {\n  const for i : 1 <= 3 {\n    T[i] = 0\n  }\n  for j : 0 < 4 {\n    T[j] = 0\n  }\n}\n";
        let f = FileData::parse(&uri("h.oak"), src);
        let md = |needle: &str| {
            let (t, _) = resolve(&f, &[], at(src, needle, 0))
                .unwrap_or_else(|| panic!("no hover for {needle}"));
            hover_markdown(&t)
        };
        let i = md("i]");
        assert!(
            i.contains("i: int (1..=3)") && i.contains("`const for`"),
            "{i}"
        );
        let j = md("j]");
        assert!(
            j.contains("j: int (0..4)") && j.contains("runtime counter"),
            "{j}"
        );
    }

    #[test]
    fn hover_for_variable_and_loop_keywords() {
        let src = "T static [4 u32]\nN const = 4\n_entry fn {\n  loop {\n    const for i < N {\n      T[i] = 0\n    }\n    break\n  }\n}\n";
        let f = FileData::parse(&uri("h.oak"), src);
        let md = |needle: &str, nth: usize, off: usize| {
            let (t, _) = resolve(&f, &[], at(src, needle, nth) + off)
                .unwrap_or_else(|| panic!("no hover for {needle}"));
            hover_markdown(&t)
        };
        assert!(md("i]", 0, 0).contains("i: int (0..N)"));
        assert!(md("i <", 0, 0).contains("i: int (0..N)"));
        assert!(md("loop", 0, 1).contains("jump"));
        // `for` in `const for` is the compile-time form
        let f0 = md("for", 0, 1);
        assert!(f0.contains("const for") && f0.contains("unrolled"), "{f0}");
        assert!(!f0.contains("runtime counting loop"), "{f0}");
        // the plain `for` keyword doc covers both forms
        let plain = docs::keyword("for").unwrap();
        assert!(plain.contains("runtime counting loop") && plain.contains("unrolls"));
        assert!(md("break", 0, 1).contains("innermost"));
        assert!(ash_asm::lang::RESERVED.contains(&"while"));
        assert!(ash_asm::lang::RESERVED.contains(&"continue"));

        assert!(ash_asm::lang::RESERVED.contains(&"loop"));
        // no bogus diagnostics: the compiler accepts the program
        let o = oakc::compile(chisel::Source::new("h.oak", src));
        assert!(o.diagnostics.is_empty());
    }

    #[test]
    fn hover_match_and_arm_bodies() {
        let src = "h fn \"thin\" {}\nN const = 4\n_entry fn {\n  match (asm { ctlr $cr }) {\n    N => h()\n    _ => { h! }\n  }\n}\n";
        let f = FileData::parse(&uri("m.oak"), src);
        let md = |needle: &str, nth: usize, off: usize| {
            let (t, _) = resolve(&f, &[], at(src, needle, nth) + off)
                .unwrap_or_else(|| panic!("no hover for {needle}"));
            hover_markdown(&t)
        };
        let m = md("match", 0, 1);
        assert!(
            m.contains("$d0") && m.contains("`_ =>`") && m.contains("compile-time"),
            "{m}"
        );
        assert!(md("N =>", 0, 0).contains("N const"));
        assert!(md("h()", 0, 0).contains("fn \"thin\""));
        assert!(ash_asm::lang::RESERVED.contains(&"match"));
        // no bogus diagnostics: the compiler accepts the program
        let o = oakc::compile(chisel::Source::new("m.oak", src));
        assert!(
            o.diagnostics.is_empty(),
            "{:?}",
            o.diagnostics.iter().map(|d| d.render()).collect::<String>()
        );
    }

    #[test]
    fn hover_keywords() {
        for (needle, nth, want) in [
            ("fn", 0, "fn [(param: Type, ...)]"),
            ("static", 0, "static"),
            ("union", 0, "bit-field"),
            ("asm {", 0, "raw instructions"),
            ("if", 0, "conditional"),
            ("else", 0, "false"),
            ("\"nude\"", 0, "nude"),
        ] {
            let md = hover_at(needle, nth, 1);
            assert!(md.contains(want), "{needle}: {md}");
        }
        // the `const` of a `const { }` block
        let src = "K static u32\nf fn {\n  let a = const { @K >> 12 }\n}\n";
        let f = FileData::parse(&uri("k.oak"), src);
        let (t, _) = resolve(&f, &[], src.find("const {").unwrap() + 1).unwrap();
        let md = hover_markdown(&t);
        assert!(
            md.contains("const { expr }") && md.contains("link-time"),
            "{md}"
        );
        let src = "K const = 1\n";
        let f = FileData::parse(&uri("k.oak"), src);
        let (t, _) = resolve(&f, &[], 3).unwrap();
        assert!(hover_markdown(&t).contains("compile-time constant"));
    }

    #[test]
    fn hover_types() {
        // `a: u8` and `b: ctl` in the asm params
        let md = hover_at("u8", 0, 0);
        assert!(md.contains("unsigned 8-bit"), "{md}");
        let md = hover_at("ctl", 0, 1);
        assert!(md.contains("control register"), "{md}");
        for t in [
            "int", "str", "reg", "ctl", "mem", "addr", "any", "u8", "u16", "u32", "ptr", "opaque",
        ] {
            assert!(docs::type_name(t).is_some(), "{t}");
        }
    }

    #[test]
    fn hover_mnemonics_and_registers() {
        let md = hover_at("syscall", 0, 1);
        assert!(md.contains("syscall"), "{md}");
        let md = hover_at("mov $d0", 0, 1);
        assert!(md.contains("movimm32") && md.contains("mov32"), "{md}");
        let md = hover_at("$d0", 0, 1);
        assert!(md.contains("data register `D0` (number 1)"), "{md}");
        let md = hover_at("$cdir", 0, 2);
        assert!(
            md.contains("control register `CDIR`") && md.contains("page-directory"),
            "{md}"
        );
        assert!(md.contains(&format!(
            "number {}",
            ash_asm::ControlRegister::CDIR.value()
        )));
    }

    #[test]
    fn hover_union_properties() {
        // Entry is 32 bits: perms is the top 4 bits
        let md = hover_at("perms.$mask", 0, 7);
        assert!(
            md.contains("Entry.perms.$mask = 4026531840 (0xf0000000)"),
            "{md}"
        );
        let md = hover_at("perms.$mask", 0, 1);
        assert!(md.contains("4 bits") && md.contains("shift 28"), "{md}");
        let md = hover_at("Entry.perms", 0, 1);
        assert!(md.contains("Entry"), "{md}");
    }

    #[test]
    fn hover_symbols_still_shadow_builtins() {
        let src = "report const = 1\n_entry fn { asm { mov $d0, report } }\n";
        let f = FileData::parse(&uri("s.oak"), src);
        let (t, _) = resolve(&f, &[], at(src, "report }", 0) + 1).unwrap();
        assert!(hover_markdown(&t).contains("report const = 1"));
    }

    /// The symbols of a broken file as recovery found them before it parsed
    /// slices of tokens: one full-length copy of the file per lost
    /// declaration, with everything else blanked.
    fn symbols_by_masking(uri: &Url, text: &str, imports: &[FileData]) -> Vec<Symbol> {
        let id = source_id(uri);
        let index = LineIndex::new(text);
        let toks = lang::lex(&Source::new(id.clone(), text), &mut Vec::new());
        let parsed = lang::parse_file(Source::new(id.clone(), text));
        let imported: Vec<_> = imports.iter().map(|f| f.source.clone()).collect();
        let analysis = oakc::analyze(Source::new(id.clone(), text), &imported);
        let mut symbols = collect_symbols(&parsed.file, &analysis, &index);
        if parsed.diagnostics.is_empty() {
            return symbols;
        }
        let starts: Vec<usize> = (0..toks.len())
            .filter(|&i| decl_start(&toks, i))
            .map(|i| toks[i].span.start.index)
            .collect();
        let known: std::collections::HashSet<usize> =
            symbols.iter().map(|s| s.name_range.0).collect();
        let chars = index.chars();
        let mut recovered = Vec::new();
        for (k, &from) in starts.iter().enumerate() {
            if known.contains(&from) {
                continue;
            }
            let to = starts.get(k + 1).copied().unwrap_or(chars.len());
            let masked: String = chars
                .iter()
                .enumerate()
                .map(|(i, &c)| {
                    if (from..to).contains(&i) || c == '\n' {
                        c
                    } else {
                        ' '
                    }
                })
                .collect();
            let seg = lang::parse_file(Source::new(id.clone(), &masked));
            recovered.extend(collect_symbols(&seg.file, &analysis, &index));
        }
        symbols.extend(recovered);
        symbols.sort_by_key(|s| s.name_range.0);
        symbols
    }

    /// Broken variants of the kernel sources: a fn that never closes before
    /// each of several declarations, and closing braces taken away.
    fn broken_kernel() -> Vec<(&'static str, String)> {
        let os = include_str!("../../os/os.oak");
        let shell = include_str!("../../os/shell.oak");
        let mut out = Vec::new();
        for (name, src) in [("os", os), ("shell", shell)] {
            let starts: Vec<usize> = src
                .match_indices('\n')
                .map(|(i, _)| i + 1)
                .filter(|&i| src[i..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
                .collect();
            for &i in starts.iter().step_by(starts.len() / 6 + 1) {
                out.push((name, format!("{}broken fn {{\n{}", &src[..i], &src[i..])));
            }
            for (k, (i, _)) in src.match_indices("\n}").enumerate() {
                if k % 7 == 3 {
                    out.push((name, format!("{}\n{}", &src[..i], &src[i + 2..])));
                }
            }
            // a struct and a const expression cut short
            out.push((name, src.replacen(" struct {", " struct {{", 1)));
            out.push((name, src.replacen(" const = ", " const = (", 1)));
            out.retain(|c| c.1 != src);
        }
        out
    }

    #[test]
    fn recovery_from_token_slices_finds_what_masking_found() {
        let core = FileData::parse(&uri("core.oak"), include_str!("../../os/core.oak"));
        let imports = std::slice::from_ref(&core);
        let cases = broken_kernel();
        assert!(cases.len() > 10);
        let mut recovered = 0;
        for (name, text) in &cases {
            let u = uri(&format!("{name}.oak"));
            let got = FileData::parse_with(&u, text, imports);
            assert!(!got.parse_ok, "{name} is not broken");
            let want = symbols_by_masking(&u, text, imports);
            assert_eq!(
                format!("{:#?}", got.symbols),
                format!("{want:#?}"),
                "{name}"
            );
            let first = lang::parse_file(Source::new("x", text));
            recovered += want.len() - collect_symbols(&first.file, &got.analysis, &got.index).len();
        }
        assert!(recovered > 50, "only {recovered} recovered");
    }

    /// Recovery used to re-parse a whole-file copy per lost declaration
    /// (os.oak with an unclosed fn near the top: 3.5 ms against 0.55 ms
    /// clean, in release). Parsing token slices keeps it near a clean parse.
    #[test]
    fn recovery_costs_about_one_parse() {
        let os = include_str!("../../os/os.oak");
        let broken = os.replacen("\n_entry fn", "\nbroken fn {\n_entry fn", 1);
        let u = uri("os.oak");
        // the best of a few runs, against noise from other tests
        let time = |text: &str| {
            (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    FileData::parse(&u, text);
                    t.elapsed()
                })
                .min()
                .unwrap()
        };
        let (clean, broken) = (time(os), time(&broken));
        // generous: the old way was ~6x a clean parse
        assert!(broken < clean * 3, "clean {clean:?}, broken {broken:?}");
    }

    /// `token_at` as it was, scanning every token
    fn token_at_by_scan(toks: &[Tok], at: usize) -> Option<usize> {
        let hit = |t: &Tok, inclusive: bool| {
            let (s, e) = (t.span.start.index, t.span.end.index);
            s <= at && (at < e || (inclusive && at == e))
        };
        let real = |t: &Tok| !matches!(t.kind, TokKind::Eof | TokKind::Newline);
        let word = |t: &Tok| matches!(t.kind, TokKind::Ident(_) | TokKind::Reg(_));
        let exact = toks.iter().position(|t| real(t) && hit(t, false));
        if let Some(i) = exact {
            // `at` is the first char of a punctuation token that directly follows a name
            let punct = !matches!(
                toks[i].kind,
                TokKind::Ident(_) | TokKind::Reg(_) | TokKind::Int(_) | TokKind::Str(_)
            ) && !matches!(
                toks[i].kind,
                TokKind::Fn
                    | TokKind::Const
                    | TokKind::Asm
                    | TokKind::If
                    | TokKind::Else
                    | TokKind::Static
                    | TokKind::Union
                    | TokKind::Struct
            );
            if punct
                && toks[i].span.start.index == at
                && i > 0
                && word(&toks[i - 1])
                && toks[i - 1].span.end.index == at
            {
                return Some(i - 1);
            }
            return Some(i);
        }
        toks.iter().position(|t| real(t) && hit(t, true))
    }

    #[test]
    fn token_at_agrees_with_a_scan() {
        let mut texts: Vec<String> = broken_kernel().into_iter().map(|c| c.1).collect();
        texts.push(include_str!("../../os/core.oak").into());
        texts.push("a\u{e9}b fn {\n  \"str\u{1F600}\" // c\n}".into());
        for text in &texts {
            let f = FileData::parse(&uri("t.oak"), text);
            for at in 0..=f.index.len() + 1 {
                assert_eq!(token_at(&f.toks, at), token_at_by_scan(&f.toks, at), "{at}");
            }
        }
    }
}
