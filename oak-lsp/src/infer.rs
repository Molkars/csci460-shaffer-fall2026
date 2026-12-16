//! Shared type inference for the language server.
//!
//! One pure module answers "what is the static type, and where does it come
//! from" for any place or expression of an oak file. Hover, definition, type
//! definition, completion and references are all thin layers over it.
//!
//! It works on the *tokens* of the file (plus the declaration tables built
//! from the parsed declarations), not on the syntax tree: the tree of a
//! function whose body does not parse is a placeholder, while the tokens of a
//! file that is being edited are always there. Everything here tolerates
//! incomplete code and answers [`Ty::Unknown`] where it cannot tell.
//!
//! Pieces:
//! - [`Ty`]: the types, `Display` prints them as source text.
//! - [`Env`]: the file and its implicit imports, with symbol and layout lookups.
//! - [`Infer`]: the scopes of one file ([`Binding`]s of `let`, parameters and
//!   loop variables, each with the token range it is visible in) and the
//!   expression typer ([`Infer::expr`], [`Infer::chain_before_dot`]).
//! - [`literal_at`], [`brace_stack`]: syntactic context helpers.

use std::fmt;

use ash_asm::lang::{Tok, TokKind, TypeRef, binop_prec};
use chisel::Spanned;
use oakc::SECTION_MACROS;

use crate::analysis::{CharRange, FileData, Member, SymKind, Symbol};

/// A static type. `Display` prints source text (`ptr [4 E]`, `fn(u32) u32`).
#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Unknown,
    /// the result of a fn without a return type
    Void,
    /// a compile-time integer
    Int,
    /// a register value, `$d0`
    Reg,
    Str,
    U8,
    U16,
    U32,
    /// the pointee of `ptr opaque`
    Opaque,
    /// a struct or a union (or a name that does not resolve)
    Named(String),
    Ptr(Box<Ty>),
    /// `[len T]`, the length as written
    Array(Box<Ty>, String),
    /// `fn(A, B) R`
    Fn(Vec<Ty>, Option<Box<Ty>>),
    /// a type used as a value: `Context` in `Context.$size`
    TypeName(String),
    /// the member `field` of the type, in `Context.flags.$offset`
    Member(String, String),
    /// the bit-field `field` of union `union`: a word of `width` bits
    Bits(String, String),
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Unknown => f.write_str("?"),
            Ty::Void => f.write_str("()"),
            Ty::Int => f.write_str("int"),
            Ty::Reg => f.write_str("register"),
            Ty::Str => f.write_str("str"),
            Ty::U8 => f.write_str("u8"),
            Ty::U16 => f.write_str("u16"),
            Ty::U32 => f.write_str("u32"),
            Ty::Opaque => f.write_str("opaque"),
            Ty::Named(n) | Ty::TypeName(n) => f.write_str(n),
            Ty::Ptr(p) => write!(f, "ptr {p}"),
            Ty::Array(t, n) => write!(f, "[{n} {t}]"),
            Ty::Fn(ps, r) => {
                let ps: Vec<_> = ps.iter().map(|p| p.to_string()).collect();
                match r {
                    Some(r) => write!(f, "fn({}) {r}", ps.join(", ")),
                    None => write!(f, "fn({})", ps.join(", ")),
                }
            }
            Ty::Member(o, m) => write!(f, "{o}.{m}"),
            Ty::Bits(u, m) => write!(f, "{u}.{m}"),
        }
    }
}

impl Ty {
    /// `ptr [N T]` is treated as `ptr T`: peel one array layer off a pointee
    fn peel_array(&self) -> &Ty {
        match self {
            Ty::Array(e, _) => e,
            other => other,
        }
    }

    /// The type through `ptr`, arrays and fn results: `ptr [4 E]` -> `E`.
    /// Only data types: a fn contributes its result.
    pub fn named_base(&self) -> Option<&str> {
        match self {
            Ty::Named(n) | Ty::TypeName(n) => Some(n),
            Ty::Ptr(p) => p.named_base(),
            Ty::Array(e, _) => e.named_base(),
            Ty::Fn(_, Some(r)) => r.named_base(),
            Ty::Member(..) | Ty::Bits(..) => None,
            _ => None,
        }
    }

    /// the declared type of a name in a type position
    pub fn named(n: &str) -> Ty {
        match n {
            "u8" => Ty::U8,
            "u16" => Ty::U16,
            "u32" => Ty::U32,
            "opaque" => Ty::Opaque,
            "int" => Ty::Int,
            "str" => Ty::Str,
            "ptr" => Ty::Ptr(Box::new(Ty::Opaque)),
            "fn" => Ty::Fn(Vec::new(), None),
            other => Ty::Named(other.to_string()),
        }
    }

    /// The type of a parsed `TypeRef`.
    pub fn from_ref(t: &TypeRef) -> Ty {
        let elem = match (&t.sig, &t.pointee) {
            (Some(s), _) => Ty::Fn(
                s.params.iter().map(Ty::from_ref).collect(),
                s.ret.as_ref().map(|r| Box::new(Ty::from_ref(r))),
            ),
            (None, Some(p)) => Ty::Ptr(Box::new(Ty::from_ref(p))),
            _ => Ty::named(&t.name.name),
        };
        match &t.len {
            Some(n) => Ty::Array(Box::new(elem), n.raw_content()),
            None => elem,
        }
    }
}

/// Where a typed thing was declared.
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    None,
    Local(Binding),
    /// a declaration: file index (0 is the open file) and symbol index
    Sym(usize, usize),
    /// a field of a struct or union declaration
    Member {
        file: usize,
        sym: usize,
        field: String,
    },
    /// a compile-time property: `base.$name`
    Prop(Box<Typed>, String),
    /// a section macro (`IMAGE_END!`) or `null`
    Builtin(String),
}

/// The type and origin of an expression.
#[derive(Clone, Debug, PartialEq)]
pub struct Typed {
    pub ty: Ty,
    pub origin: Origin,
    /// the value is read from a static place (a static, an element or a
    /// field): the compiler does not take `.field` of a pointer there, it
    /// wants an index (`P[0].f`) or a local first
    pub no_dot: bool,
}

impl Typed {
    fn of(ty: Ty) -> Typed {
        Typed {
            ty,
            origin: Origin::None,
            no_dot: false,
        }
    }
    pub fn unknown() -> Typed {
        Typed::of(Ty::Unknown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindKind {
    Let,
    Param,
    For,
    ConstFor,
}

/// A name bound inside a function: `let`, a parameter or a loop variable.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub name: String,
    pub kind: BindKind,
    /// the name where it is bound
    pub decl: CharRange,
    /// the token index of the name where it is bound
    pub decl_tok: usize,
    /// tokens `[start, end)` where the name resolves to this binding
    pub vis: (usize, usize),
    pub ty: Ty,
    /// written `let x: T`, or a parameter type
    pub annotated: bool,
    /// the fn that owns a parameter
    pub owner: Option<String>,
    /// the range of a loop: `0..N`
    pub header: Option<String>,
}

pub type SymId = (usize, usize);

/// The open file (index 0) and the files it imports implicitly.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub file: &'a FileData,
    pub others: &'a [FileData],
}

impl<'a> Env<'a> {
    pub fn new(file: &'a FileData, others: &'a [FileData]) -> Env<'a> {
        Env { file, others }
    }

    pub fn file_at(&self, i: usize) -> &'a FileData {
        if i == 0 {
            self.file
        } else {
            &self.others[i - 1]
        }
    }

    pub fn files(&self) -> impl Iterator<Item = (usize, &'a FileData)> {
        std::iter::once(self.file)
            .chain(self.others.iter())
            .enumerate()
    }

    pub fn sym(&self, id: SymId) -> &'a Symbol {
        &self.file_at(id.0).symbols[id.1]
    }

    pub fn lookup(&self, name: &str, pred: impl Fn(&Symbol) -> bool) -> Option<SymId> {
        self.files().find_map(|(fi, f)| {
            f.named(name)
                .iter()
                .find(|&&si| pred(&f.symbols[si]))
                .map(|&si| (fi, si))
        })
    }

    /// a struct or union declaration
    pub fn type_sym(&self, name: &str) -> Option<SymId> {
        self.lookup(name, |s| matches!(s.kind, SymKind::Struct | SymKind::Union))
    }

    /// The declaration of the struct or union that `ty` is, through pointers
    /// and arrays.
    pub fn type_decl_of(&self, ty: &Ty) -> Option<SymId> {
        self.type_sym(ty.named_base()?)
    }

    /// bytes and alignment of a type, when known
    pub fn size_align(&self, ty: &Ty) -> Option<(u32, u32)> {
        match ty {
            Ty::U8 => Some((1, 1)),
            Ty::U16 => Some((2, 2)),
            Ty::U32 | Ty::Ptr(_) | Ty::Fn(..) => Some((4, 4)),
            Ty::Named(n) => {
                let s = self.sym(self.type_sym(n)?);
                match s.kind {
                    SymKind::Struct => s.struct_layout.as_ref().map(|l| (l.size, l.align)),
                    _ => s.layout.as_ref().map(|l| (l.bits / 8, l.bits / 8)),
                }
            }
            _ => None,
        }
    }

    /// field `name` of the struct `owner`
    pub fn struct_member(&self, owner: &str, name: &str) -> Option<(SymId, &'a Member)> {
        let id = self.lookup(owner, |s| s.kind == SymKind::Struct)?;
        let m = self.sym(id).members.iter().find(|m| m.name == name)?;
        Some((id, m))
    }

    /// the field `path` (`a.b`) of the struct `owner`, through fields that
    /// are structs themselves
    pub fn member_path(&self, owner: &str, path: &str) -> Option<(SymId, &'a Member)> {
        let mut parts = path.split('.');
        let mut found = self.struct_member(owner, parts.next()?)?;
        for p in parts {
            let Ty::Named(n) = &found.1.ty else {
                return None;
            };
            found = self.struct_member(n, p)?;
        }
        Some(found)
    }
}

/// A struct or union that `.` can reach into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agg {
    pub sym: SymId,
    pub is_struct: bool,
}

/// One member offered after a `.`.
#[derive(Clone, Debug)]
pub struct MemberItem {
    pub name: String,
    pub ty: Ty,
    pub origin: Origin,
}

/// Per-file inference state: the token pairing and every binding.
pub struct Infer<'a> {
    pub env: Env<'a>,
    pub toks: &'a [Tok],
    pub pair: Vec<Option<usize>>,
    /// per token: inside an `asm { }` block of a fn, where its locals are not visible
    pub inline_asm: Vec<bool>,
    pub binds: Vec<Binding>,
    /// follow `.field` through a static pointer too (the compiler does not):
    /// right for hover and definition, wrong for completion
    pub lenient: bool,
}

/// The typing machinery, borrowed from [`Infer`] (or from one still being
/// built, whose bindings are those found so far).
#[derive(Clone, Copy)]
pub struct Cx<'x, 'a> {
    pub env: &'x Env<'a>,
    pub toks: &'x [Tok],
    pub pair: &'x [Option<usize>],
    pub inline_asm: &'x [bool],
    pub binds: &'x [Binding],
    pub lenient: bool,
}

impl<'a> Infer<'a> {
    pub fn new(env: Env<'a>) -> Infer<'a> {
        let toks: &'a [Tok] = &env.file.toks;
        let pair = pairs(toks);
        let inline_asm = inline_asm_map(toks);
        let binds = collect_bindings(&env, toks, &pair, &inline_asm);
        Infer {
            env,
            toks,
            pair,
            inline_asm,
            binds,
            lenient: true,
        }
    }

    pub fn cx(&self) -> Cx<'_, 'a> {
        Cx {
            env: &self.env,
            toks: self.toks,
            pair: &self.pair,
            inline_asm: &self.inline_asm,
            binds: &self.binds,
            lenient: self.lenient,
        }
    }

    /// The type of the tokens `lo..hi` as an expression, as seen at token `at`.
    pub fn expr(&self, lo: usize, hi: usize, at: usize) -> Typed {
        self.cx().expr_range(lo, hi, at)
    }

    /// The bindings visible at token `at`, innermost last, shadowed ones removed.
    pub fn visible(&self, at: usize) -> Vec<&Binding> {
        self.cx().visible(at)
    }

    /// The innermost binding named `name` visible at token `at`.
    pub fn local(&self, name: &str, at: usize) -> Option<&Binding> {
        self.cx().local(name, at)
    }

    /// Whether the binding declared at token `decl_tok` is what `name` means
    /// at token `at`: [`Infer::visible`] without the allocation.
    pub fn visible_has(&self, name: &str, decl_tok: usize, at: usize) -> bool {
        self.local(name, at).is_some_and(|b| b.decl_tok == decl_tok)
    }

    pub fn binding_at_decl(&self, range: CharRange) -> Option<&Binding> {
        self.binds.iter().find(|b| b.decl == range)
    }

    /// The type of the place or value the chain before the `.` at token `dot`
    /// ends with: `A[i].f` for the dot after `f`.
    pub fn chain_before_dot(&self, dot: usize) -> Option<Typed> {
        let start = chain_start(self.toks, &self.pair, dot)?;
        Some(self.expr(start, dot, dot))
    }

    /// The type of the chain that ends with the identifier at token `ti`.
    #[cfg(test)]
    pub fn chain_ending_at(&self, ti: usize) -> Typed {
        match chain_start(self.toks, &self.pair, ti + 1) {
            Some(s) => self.expr(s, ti + 1, ti),
            None => Typed::unknown(),
        }
    }

    #[cfg(test)]
    pub fn members(&self, t: &Typed) -> Vec<MemberItem> {
        self.cx().members(t)
    }
}

impl<'x, 'a> Cx<'x, 'a> {
    /// locals do not exist inside an inline `asm { }`: names there resolve at
    /// compile time, where only `const for` variables live
    fn hidden(&self, b: &Binding, at: usize) -> bool {
        self.inline_asm.get(at).copied().unwrap_or(false) && !matches!(b.kind, BindKind::ConstFor)
    }

    pub fn visible(&self, at: usize) -> Vec<&'x Binding> {
        let mut out: Vec<&Binding> = Vec::new();
        for b in self.binds.iter().rev() {
            if self.hidden(b, at) {
                continue;
            }
            if b.vis.0 <= at && at < b.vis.1 && !out.iter().any(|o| o.name == b.name) {
                out.push(b);
            }
        }
        out.reverse();
        out
    }

    fn local(&self, name: &str, at: usize) -> Option<&'x Binding> {
        self.binds
            .iter()
            .rev()
            .find(|b| b.vis.0 <= at && at < b.vis.1 && b.name == name && !self.hidden(b, at))
    }

    pub fn expr_range(&self, lo: usize, hi: usize, at: usize) -> Typed {
        let mut c = Cur {
            cx: *self,
            i: lo,
            end: hi.min(self.toks.len()),
            at,
            nest: 0,
        };
        c.expr()
    }

    fn text(&self, lo: usize, hi: usize) -> String {
        // a type or length as written, spaces collapsed
        if lo >= hi || hi > self.toks.len() {
            return String::new();
        }
        let r = (
            self.toks[lo].span.start.index,
            self.toks[hi - 1].span.end.index,
        );
        self.env
            .file
            .text(r)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// the declaration a name stands for, other than a local
    fn name_sym(&self, name: &str) -> Typed {
        let env = self.env;
        let pick = |want: &dyn Fn(&Symbol) -> bool| env.lookup(name, want);
        if let Some(id) = pick(&|s| s.kind == SymKind::Static) {
            let s = env.sym(id);
            return Typed {
                ty: s.ty.clone().unwrap_or(Ty::Unknown),
                origin: Origin::Sym(id.0, id.1),
                no_dot: true,
            };
        }
        if let Some(id) = pick(&|s| s.kind == SymKind::Const) {
            let s = env.sym(id);
            return Typed {
                ty: s.ty.clone().unwrap_or(Ty::Int),
                origin: Origin::Sym(id.0, id.1),
                no_dot: false,
            };
        }
        if let Some(id) = pick(&|s| s.kind == SymKind::Fn) {
            let s = env.sym(id);
            let ps = s
                .params
                .iter()
                .map(|p| p.ty_val.clone().unwrap_or(Ty::Unknown))
                .collect();
            return Typed {
                ty: Ty::Fn(ps, s.ret_ty.clone().map(Box::new)),
                origin: Origin::Sym(id.0, id.1),
                no_dot: false,
            };
        }
        if let Some(id) = pick(&|s| matches!(s.kind, SymKind::Struct | SymKind::Union)) {
            return Typed {
                ty: Ty::TypeName(name.to_string()),
                origin: Origin::Sym(id.0, id.1),
                no_dot: false,
            };
        }
        if let Some(id) = pick(&|s| s.kind == SymKind::Asm) {
            return Typed {
                ty: Ty::Unknown,
                origin: Origin::Sym(id.0, id.1),
                no_dot: false,
            };
        }
        if matches!(
            name,
            "u8" | "u16" | "u32" | "ptr" | "opaque" | "int" | "str"
        ) {
            return Typed {
                ty: Ty::TypeName(name.to_string()),
                origin: Origin::None,
                no_dot: false,
            };
        }
        Typed::unknown()
    }

    /// The type of the name `name` used at token `at`: a local first.
    pub fn name(&self, name: &str, at: usize) -> Typed {
        if let Some(b) = self.local(name, at) {
            // a local is a runtime word even when it was set from a number
            let ty = match (&b.ty, b.kind) {
                (Ty::Int, BindKind::ConstFor) => Ty::Int,
                (Ty::Int, _) => Ty::U32,
                (t, _) => t.clone(),
            };
            return Typed {
                ty,
                origin: Origin::Local(b.clone()),
                no_dot: false,
            };
        }
        if name == "null" && self.env.lookup("null", |_| true).is_none() {
            return Typed {
                ty: Ty::Ptr(Box::new(Ty::Opaque)),
                origin: Origin::Builtin("null".into()),
                no_dot: false,
            };
        }
        self.name_sym(name)
    }

    /// the struct or union that `.` on `t` reaches into
    pub fn aggregate(&self, t: &Typed) -> Option<Agg> {
        let name = match &t.ty {
            Ty::Named(n) => n,
            Ty::Ptr(p) if !t.no_dot || self.lenient => match p.peel_array() {
                Ty::Named(n) => n,
                _ => return None,
            },
            _ => return None,
        };
        let id = self.env.type_sym(name)?;
        Some(Agg {
            sym: id,
            is_struct: self.env.sym(id).kind == SymKind::Struct,
        })
    }

    /// the members `.` offers after `t`, in declaration order
    pub fn members(&self, t: &Typed) -> Vec<MemberItem> {
        // the type itself: its fields name `Type.field.$offset`
        if let Ty::TypeName(n) = &t.ty {
            return self.type_members(n, Some((n, String::new())));
        }
        // `Type.a.b`, when `a` is a struct itself
        if let Ty::Member(o, path) = &t.ty {
            return match self.env.member_path(o, path) {
                Some((
                    _,
                    Member {
                        ty: Ty::Named(n), ..
                    },
                )) if self.env.lookup(n, |s| s.kind == SymKind::Struct).is_some() => {
                    self.type_members(n, Some((o, format!("{path}."))))
                }
                _ => Vec::new(),
            };
        }
        match self.aggregate(t) {
            Some(a) => self.type_members(&self.env.sym(a.sym).name, None),
            None => Vec::new(),
        }
    }

    /// The members of the struct or union `owner`. `as_type` is `(root,
    /// prefix)` when they are reached from a type name, `root.prefix.field`:
    /// they then stand for their layout properties, not for values.
    fn type_members(&self, owner: &str, as_type: Option<(&str, String)>) -> Vec<MemberItem> {
        let Some(id) = self.env.type_sym(owner) else {
            return Vec::new();
        };
        let s = self.env.sym(id);
        let origin = |f: &str| Origin::Member {
            file: id.0,
            sym: id.1,
            field: f.to_string(),
        };
        match s.kind {
            SymKind::Struct => s
                .members
                .iter()
                .map(|m| MemberItem {
                    name: m.name.clone(),
                    ty: match &as_type {
                        Some((root, pre)) => {
                            Ty::Member(root.to_string(), format!("{pre}{}", m.name))
                        }
                        None => m.ty.clone(),
                    },
                    origin: origin(&m.name),
                })
                .collect(),
            _ => s
                .fields
                .iter()
                .map(|(n, _)| MemberItem {
                    name: n.clone(),
                    ty: match &as_type {
                        Some((root, pre)) => Ty::Member(root.to_string(), format!("{pre}{n}")),
                        None => Ty::Bits(owner.to_string(), n.clone()),
                    },
                    origin: origin(n),
                })
                .collect(),
        }
    }

    /// `t.name`, a member or a compile-time property
    pub fn field(&self, t: &Typed, name: &str) -> Typed {
        if name.starts_with('$') {
            return Typed {
                ty: Ty::Int,
                origin: Origin::Prop(Box::new(t.clone()), name.to_string()),
                no_dot: false,
            };
        }
        let Some(m) = self.members(t).into_iter().find(|m| m.name == name) else {
            return Typed::unknown();
        };
        Typed {
            ty: m.ty,
            origin: m.origin,
            no_dot: !matches!(t.ty, Ty::TypeName(_) | Ty::Member(..)),
        }
    }

    fn index(&self, base: &Typed) -> Typed {
        let ty = match &base.ty {
            Ty::Array(e, _) => (**e).clone(),
            Ty::Ptr(p) => match p.peel_array() {
                Ty::Opaque | Ty::Unknown => Ty::Unknown,
                e => e.clone(),
            },
            _ => Ty::Unknown,
        };
        Typed {
            ty,
            origin: Origin::None,
            no_dot: true,
        }
    }

    fn deref(&self, p: &Typed) -> Typed {
        let ty = match &p.ty {
            Ty::Ptr(e) => match e.peel_array() {
                Ty::Opaque | Ty::Unknown => Ty::U32,
                e => e.clone(),
            },
            _ => Ty::U32,
        };
        Typed::of(ty)
    }

    /// the type of `a op b`
    fn binary(&self, l: &Typed, op: &TokKind, r: &Typed) -> Typed {
        let ptr = |t: &Typed| matches!(t.ty, Ty::Ptr(_));
        let ty = match op {
            TokKind::Plus if ptr(l) && !ptr(r) => l.ty.clone(),
            TokKind::Plus if ptr(r) && !ptr(l) => r.ty.clone(),
            TokKind::Minus if ptr(l) && ptr(r) => Ty::Int,
            TokKind::Minus if ptr(l) => l.ty.clone(),
            _ if l.ty == Ty::Int && r.ty == Ty::Int => Ty::Int,
            _ => Ty::U32,
        };
        Typed::of(ty)
    }

    /// Parse a type at token `i` (not past `end`); returns it and the index after it.
    pub fn parse_ty(&self, i: usize, end: usize) -> Option<(Ty, usize)> {
        let end = end.min(self.toks.len());
        if i >= end {
            return None;
        }
        match &self.toks[i].kind {
            TokKind::Ident(n) if n == "ptr" => {
                if i + 1 < end && starts_type(&self.toks[i + 1].kind) {
                    let (p, next) = self.parse_ty(i + 1, end)?;
                    Some((Ty::Ptr(Box::new(p)), next))
                } else {
                    Some((Ty::Ptr(Box::new(Ty::Opaque)), i + 1))
                }
            }
            TokKind::Ident(n) => Some((Ty::named(n), i + 1)),
            TokKind::Fn => {
                let mut j = i + 1;
                let mut params = Vec::new();
                if j < end && self.toks[j].kind == TokKind::LParen {
                    let close = self.pair[j]?;
                    let mut k = j + 1;
                    while k < close {
                        match self.parse_ty(k, close) {
                            Some((t, next)) => {
                                params.push(t);
                                k = next;
                            }
                            None => k += 1,
                        }
                    }
                    j = close + 1;
                }
                let ret = if j < end && starts_type(&self.toks[j].kind) {
                    let (r, next) = self.parse_ty(j, end)?;
                    j = next;
                    Some(Box::new(r))
                } else {
                    None
                };
                Some((Ty::Fn(params, ret), j))
            }
            TokKind::LBracket => {
                let close = self.pair[i]?;
                if close > end {
                    return None;
                }
                // the element type is the tail of the brackets: `ptr T`,
                // `fn(..) R` or a name
                let inner = i + 1..close;
                let mut s = *inner
                    .clone()
                    .find(|&k| self.toks[k].kind == TokKind::Fn)
                    .as_ref()
                    .unwrap_or(&close.saturating_sub(1));
                if s <= i {
                    return None;
                }
                if self.toks[s].kind != TokKind::Fn {
                    while s > i + 2
                        && matches!(&self.toks[s - 1].kind, TokKind::Ident(p) if p == "ptr")
                    {
                        s -= 1;
                    }
                }
                if s <= i + 1 {
                    return None;
                }
                let len = self.text(i + 1, s);
                let (elem, _) = self.parse_ty(s, close)?;
                Some((Ty::Array(Box::new(elem), len), close + 1))
            }
            _ => None,
        }
    }
}

fn starts_type(k: &TokKind) -> bool {
    matches!(k, TokKind::Ident(_) | TokKind::LBracket | TokKind::Fn)
}

/// Matching `{}` `()` `[]`, each kind on its own so a stray bracket of one
/// kind does not break the others.
pub fn pairs(toks: &[Tok]) -> Vec<Option<usize>> {
    let mut out = vec![None; toks.len()];
    let mut st: [Vec<usize>; 3] = Default::default();
    for (i, t) in toks.iter().enumerate() {
        let (kind, open) = match t.kind {
            TokKind::LBrace => (0, true),
            TokKind::RBrace => (0, false),
            TokKind::LParen => (1, true),
            TokKind::RParen => (1, false),
            TokKind::LBracket => (2, true),
            TokKind::RBracket => (2, false),
            _ => continue,
        };
        if open {
            st[kind].push(i);
        } else if let Some(o) = st[kind].pop() {
            out[o] = Some(i);
            out[i] = Some(o);
        }
    }
    out
}

/// a token that starts a binary operator (the parser's table)
fn binop(k: &TokKind) -> bool {
    binop_prec(k).is_some()
}

/// words that are followed by a parenthesised operand, not a call
const NOT_CALLEES: &[&str] = &[
    "if", "while", "match", "return", "deref", "as", "for", "let", "else", "loop", "break",
    "continue",
];

/// The expression typer: a cursor over the tokens `i..end`.
struct Cur<'x, 'a> {
    cx: Cx<'x, 'a>,
    i: usize,
    end: usize,
    /// the token the expression is seen from, for scopes
    at: usize,
    nest: usize,
}

impl<'x, 'a> Cur<'x, 'a> {
    fn skip_nl(&mut self) {
        while self.nest > 0 && self.i < self.end && self.cx.toks[self.i].kind == TokKind::Newline {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<&'x TokKind> {
        self.skip_nl();
        if self.i < self.end {
            Some(&self.cx.toks[self.i].kind)
        } else {
            None
        }
    }

    fn adjacent(&self, a: usize, b: usize) -> bool {
        b < self.cx.toks.len() && self.cx.toks[a].span.end.index == self.cx.toks[b].span.start.index
    }

    fn expr(&mut self) -> Typed {
        self.binary(0)
    }

    /// precedence climbing over the parser's operator table
    fn binary(&mut self, min_prec: u8) -> Typed {
        let mut l = self.cast();
        while let Some(k) = self.peek() {
            let Some((prec, _)) = binop_prec(k) else {
                break;
            };
            if prec < min_prec {
                break;
            }
            self.i += 1;
            // a newline after an operator continues the expression
            while self.i < self.end && self.cx.toks[self.i].kind == TokKind::Newline {
                self.i += 1;
            }
            let r = self.binary(prec + 1);
            l = self.cx.binary(&l, k, &r);
        }
        l
    }

    /// `unary (as Type)*`: as in the parser, a cast binds looser than a
    /// prefix operator and tighter than any binary one
    fn cast(&mut self) -> Typed {
        let mut t = self.unary();
        while let Some(TokKind::Ident(a)) = self.peek() {
            if a != "as" {
                break;
            }
            self.i += 1;
            match self.cx.parse_ty(self.i, self.end) {
                Some((ty, next)) => {
                    self.i = next;
                    t = Typed::of(ty);
                }
                None => return Typed::unknown(),
            }
        }
        t
    }

    fn unary(&mut self) -> Typed {
        let Some(k) = self.peek() else {
            return Typed::unknown();
        };
        match k {
            TokKind::Minus | TokKind::Tilde | TokKind::Bang => {
                self.i += 1;
                let o = self.unary();
                Typed::of(if o.ty == Ty::Int { Ty::Int } else { Ty::U32 })
            }
            TokKind::Amp => {
                self.i += 1;
                let p = self.unary();
                match p.ty {
                    Ty::Unknown => Typed::unknown(),
                    ty => Typed::of(Ty::Ptr(Box::new(ty))),
                }
            }
            TokKind::At => {
                self.i += 1;
                let Some(TokKind::Ident(n)) = self.peek() else {
                    return Typed::unknown();
                };
                self.i += 1;
                let t = self.cx.name_sym(n);
                match (&t.origin, &t.ty) {
                    (Origin::Sym(..), Ty::Array(e, _)) => Typed::of(Ty::Ptr(e.clone())),
                    (Origin::Sym(..), Ty::Fn(..)) => Typed::of(Ty::Ptr(Box::new(Ty::Opaque))),
                    (Origin::Sym(..), ty) if *ty != Ty::Unknown => {
                        Typed::of(Ty::Ptr(Box::new(ty.clone())))
                    }
                    _ => Typed::of(Ty::U32),
                }
            }
            TokKind::Ident(n)
                if n == "deref"
                    && self.i + 1 < self.end
                    && !matches!(
                        self.cx.toks[self.i + 1].kind,
                        TokKind::Assign
                            | TokKind::LBracket
                            | TokKind::Dot
                            | TokKind::Bang
                            | TokKind::Newline
                    ) =>
            {
                self.i += 1;
                let p = self.unary();
                self.cx.deref(&p)
            }
            _ => {
                let p = self.primary();
                self.postfix(p)
            }
        }
    }

    fn primary(&mut self) -> Typed {
        let Some(k) = self.peek() else {
            return Typed::unknown();
        };
        let i = self.i;
        match k {
            TokKind::Int(_) => {
                self.i += 1;
                Typed::of(Ty::Int)
            }
            TokKind::Str(_) => {
                self.i += 1;
                Typed::of(Ty::Str)
            }
            TokKind::Reg(_) => {
                self.i += 1;
                Typed::of(Ty::Reg)
            }
            TokKind::LParen => {
                let Some(close) = self.cx.pair[i].filter(|&c| c < self.end) else {
                    self.i = self.end;
                    return Typed::unknown();
                };
                let mut c = Cur {
                    cx: self.cx,
                    i: i + 1,
                    end: close,
                    at: self.at,
                    nest: self.nest + 1,
                };
                let inner = c.expr();
                self.i = close + 1;
                Typed {
                    origin: Origin::None,
                    ..inner
                }
            }
            TokKind::LBrace => {
                let close = self.cx.pair[i].unwrap_or(self.end).min(self.end);
                self.i = (close + 1).min(self.end.max(i + 1));
                match (
                    self.cx.toks.get(i + 1).map(|t| &t.kind),
                    self.cx.toks.get(i + 2).map(|t| &t.kind),
                ) {
                    (Some(TokKind::Colon), Some(TokKind::Ident(t))) => Typed::of(Ty::named(t)),
                    _ => Typed::unknown(),
                }
            }
            TokKind::Const => {
                // `const { expr }`
                if self
                    .cx
                    .toks
                    .get(i + 1)
                    .is_some_and(|t| t.kind == TokKind::LBrace)
                    && let Some(close) = self.cx.pair[i + 1].filter(|&c| c <= self.end)
                {
                    let mut c = Cur {
                        cx: self.cx,
                        i: i + 2,
                        end: close,
                        at: self.at,
                        nest: self.nest + 1,
                    };
                    let inner = c.expr();
                    self.i = close + 1;
                    return Typed::of(inner.ty);
                }
                self.i += 1;
                Typed::unknown()
            }
            TokKind::Asm => {
                self.i += 1;
                if self.i < self.end && self.cx.toks[self.i].kind == TokKind::LBrace {
                    self.i = self.cx.pair[self.i]
                        .map_or(self.end, |c| c + 1)
                        .min(self.end);
                }
                Typed::of(Ty::U32)
            }
            TokKind::Ident(n) => {
                self.i += 1;
                // `name!` and `name!(args)`
                if self.i < self.end
                    && self.cx.toks[self.i].kind == TokKind::Bang
                    && self.adjacent(i, self.i)
                {
                    self.i += 1;
                    if self.i < self.end
                        && self.cx.toks[self.i].kind == TokKind::LParen
                        && self.adjacent(self.i - 1, self.i)
                    {
                        self.i = self.cx.pair[self.i]
                            .map_or(self.end, |c| c + 1)
                            .min(self.end);
                    }
                    if SECTION_MACROS.contains(&n.as_str())
                        && self.cx.env.lookup(n, |s| s.kind == SymKind::Asm).is_none()
                    {
                        return Typed {
                            ty: Ty::U32,
                            origin: Origin::Builtin(format!("{n}!")),
                            no_dot: false,
                        };
                    }
                    return match self.cx.env.lookup(n, |s| s.kind == SymKind::Asm) {
                        Some((f, s)) => Typed {
                            ty: Ty::Unknown,
                            origin: Origin::Sym(f, s),
                            no_dot: false,
                        },
                        None => Typed::unknown(),
                    };
                }
                self.cx.name(n, self.at)
            }
            _ => Typed::unknown(),
        }
    }

    fn postfix(&mut self, mut t: Typed) -> Typed {
        while let Some(k) = self.peek() {
            match k {
                TokKind::Dot => {
                    self.i += 1;
                    match self.peek() {
                        Some(TokKind::Ident(n)) => {
                            self.i += 1;
                            t = self.cx.field(&t, n);
                        }
                        Some(TokKind::Reg(n)) if !n.is_empty() => {
                            self.i += 1;
                            t = self.cx.field(&t, &format!("${n}"));
                        }
                        _ => return Typed::unknown(),
                    }
                }
                TokKind::LBracket => {
                    let Some(close) = self.cx.pair[self.i].filter(|&c| c < self.end) else {
                        self.i = self.end;
                        return Typed::unknown();
                    };
                    self.i = close + 1;
                    t = self.cx.index(&t);
                }
                TokKind::LParen
                    if matches!(t.ty, Ty::Fn(..) | Ty::Unknown) || t.origin != Origin::None =>
                {
                    let Some(close) = self.cx.pair[self.i].filter(|&c| c < self.end) else {
                        self.i = self.end;
                        return Typed::unknown();
                    };
                    self.i = close + 1;
                    t = match &t.ty {
                        Ty::Fn(_, r) => Typed::of(r.as_deref().cloned().unwrap_or(Ty::Void)),
                        _ => Typed::unknown(),
                    };
                }
                _ => break,
            }
        }
        t
    }
}

/// The first token of the postfix chain (`a.b[i].c(x)`) that ends right before
/// token `end` (exclusive), which should be the `.` of a member access or the
/// token after an identifier. `None` if what precedes is not a chain.
pub fn chain_start(toks: &[Tok], pair: &[Option<usize>], end: usize) -> Option<usize> {
    let mut p = end.checked_sub(1)?;
    // when `end` is a dot the chain is what is before it; when it is the
    // token after an ident, the ident itself ends the chain
    loop {
        match &toks[p].kind {
            TokKind::RBracket => {
                let open = pair[p]?;
                p = open.checked_sub(1)?;
            }
            TokKind::RParen => {
                let open = pair[p]?;
                let before = open.checked_sub(1).map(|b| &toks[b].kind);
                match before {
                    // a call: the callee is part of the chain
                    Some(TokKind::Ident(n)) if !NOT_CALLEES.contains(&n.as_str()) => {
                        p = open - 1;
                    }
                    Some(TokKind::RBracket | TokKind::RParen) => p = open - 1,
                    // a parenthesised group is the root
                    _ => return Some(open),
                }
            }
            TokKind::Ident(_) | TokKind::Reg(_) => {
                // `.name` continues the chain to the left
                if p >= 1 && toks[p - 1].kind == TokKind::Dot {
                    p = p.checked_sub(2)?;
                    // what is left of the dot must end an element
                    if !matches!(
                        toks[p].kind,
                        TokKind::Ident(_)
                            | TokKind::RBracket
                            | TokKind::RParen
                            | TokKind::Int(_)
                            | TokKind::Str(_)
                            | TokKind::Reg(_)
                    ) {
                        return None;
                    }
                    continue;
                }
                // `@name.` is an address, not a place
                if p >= 1 && toks[p - 1].kind == TokKind::At {
                    return None;
                }
                return Some(p);
            }
            TokKind::Bang => {
                // `NAME!` as a value
                p = p.checked_sub(1)?;
                if !matches!(toks[p].kind, TokKind::Ident(_)) {
                    return None;
                }
            }
            TokKind::Int(_) | TokKind::Str(_) => return Some(p),
            _ => return None,
        }
    }
}

/// For each token, is it inside an `asm { }` block that is inside a fn body.
fn inline_asm_map(toks: &[Tok]) -> Vec<bool> {
    let mut out = Vec::with_capacity(toks.len());
    let mut st: Vec<BraceKind> = Vec::new();
    for i in 0..toks.len() {
        out.push(st.contains(&BraceKind::Fn) && st.contains(&BraceKind::Asm));
        match toks[i].kind {
            TokKind::LBrace => st.push(brace_kind(toks, i)),
            TokKind::RBrace => {
                st.pop();
            }
            _ => {}
        }
    }
    out
}

// ---- scopes ----

fn is_stmt_start(toks: &[Tok], i: usize) -> bool {
    match i.checked_sub(1).map(|p| &toks[p].kind) {
        None => true,
        Some(
            TokKind::Newline
            | TokKind::Semi
            | TokKind::LBrace
            | TokKind::RBrace
            | TokKind::FatArrow,
        ) => true,
        Some(TokKind::Else) => false,
        _ => false,
    }
}

/// The index of the token that ends the statement starting at `i`: a
/// newline or `;` outside brackets (not after a binary operator), or the `}`
/// closing the block.
fn stmt_end(toks: &[Tok], i: usize) -> usize {
    let mut depth = 0usize;
    for k in i..toks.len() {
        match toks[k].kind {
            TokKind::LBrace | TokKind::LParen | TokKind::LBracket => depth += 1,
            TokKind::RBrace if depth == 0 => return k,
            TokKind::RBrace | TokKind::RParen | TokKind::RBracket => {
                depth = depth.saturating_sub(1)
            }
            TokKind::Eof => return k,
            TokKind::Semi if depth == 0 => return k,
            TokKind::Newline if depth == 0 => {
                if k > i && (binop(&toks[k - 1].kind) || toks[k - 1].kind == TokKind::Assign) {
                    continue;
                }
                return k;
            }
            _ => {}
        }
    }
    toks.len()
}

fn collect_bindings(
    env: &Env,
    toks: &[Tok],
    pair: &[Option<usize>],
    inline_asm: &[bool],
) -> Vec<Binding> {
    let n = toks.len();
    let mut binds: Vec<Binding> = Vec::new();
    // open braces, innermost last
    let mut open: Vec<usize> = Vec::new();
    let close_of = |o: usize| pair[o].unwrap_or(n);
    let range = |t: &Tok| (t.span.start.index, t.span.end.index);
    let mut i = 0;
    while i < n {
        match &toks[i].kind {
            TokKind::LBrace => open.push(i),
            TokKind::RBrace => {
                open.pop();
            }
            // `name fn(params) ... {` and `name asm(params) {`
            TokKind::Fn | TokKind::Asm
                if open.is_empty() && i >= 1 && matches!(toks[i - 1].kind, TokKind::Ident(_)) =>
            {
                let TokKind::Ident(owner) = &toks[i - 1].kind else {
                    unreachable!()
                };
                // the body is the first `{` after the optional params
                let mut j = i + 1;
                let mut params: Vec<(usize, Ty, bool)> = Vec::new();
                if j < n && toks[j].kind == TokKind::LParen {
                    let close = pair[j].unwrap_or(n);
                    let cx = Cx {
                        env,
                        toks,
                        pair,
                        inline_asm,
                        binds: &binds,
                        lenient: true,
                    };
                    let mut k = j + 1;
                    while k < close {
                        if let TokKind::Ident(_) = &toks[k].kind {
                            // `name` or `name: Type`
                            if k + 1 < close && toks[k + 1].kind == TokKind::Colon {
                                match cx.parse_ty(k + 2, close) {
                                    Some((t, next)) => {
                                        params.push((k, t, true));
                                        k = next;
                                    }
                                    None => {
                                        params.push((k, Ty::Unknown, false));
                                        k += 2;
                                    }
                                }
                            } else {
                                params.push((k, Ty::Unknown, false));
                                k += 1;
                            }
                            // skip to the next comma
                            while k < close && toks[k].kind != TokKind::Comma {
                                k += 1;
                            }
                        }
                        k += 1;
                    }
                    j = close + 1;
                }
                while j < n
                    && !matches!(
                        toks[j].kind,
                        TokKind::LBrace | TokKind::Newline | TokKind::Eof
                    )
                {
                    j += 1;
                }
                let (vs, ve) = if j < n && toks[j].kind == TokKind::LBrace {
                    (j, close_of(j))
                } else {
                    (j.min(n), j.min(n))
                };
                for (k, ty, annotated) in params {
                    let TokKind::Ident(name) = &toks[k].kind else {
                        continue;
                    };
                    binds.push(Binding {
                        name: name.clone(),
                        kind: BindKind::Param,
                        decl: range(&toks[k]),
                        decl_tok: k,
                        vis: (vs, ve),
                        ty,
                        annotated,
                        owner: Some(owner.clone()),
                        header: None,
                    });
                }
            }
            TokKind::Ident(w) if w == "let" && !open.is_empty() && is_stmt_start(toks, i) => {
                if let Some(TokKind::Ident(name)) = toks.get(i + 1).map(|t| &t.kind) {
                    let end = stmt_end(toks, i);
                    let cx = Cx {
                        env,
                        toks,
                        pair,
                        inline_asm,
                        binds: &binds,
                        lenient: true,
                    };
                    let mut j = i + 2;
                    let mut ty = None;
                    if toks.get(j).is_some_and(|t| t.kind == TokKind::Colon) {
                        if let Some((t, next)) = cx.parse_ty(j + 1, end) {
                            ty = Some(t);
                            j = next;
                        } else {
                            // an unparsable annotation: skip to `=`
                            while j < end && toks[j].kind != TokKind::Assign {
                                j += 1;
                            }
                        }
                    }
                    let annotated = ty.is_some();
                    let init_ty =
                        if toks.get(j).is_some_and(|t| t.kind == TokKind::Assign) && j + 1 < end {
                            cx.expr_range(j + 1, end, i).ty
                        } else {
                            Ty::Unknown
                        };
                    let ty = ty.unwrap_or(match init_ty {
                        Ty::Unknown
                        | Ty::Void
                        | Ty::Bits(..)
                        | Ty::Array(..)
                        | Ty::TypeName(_)
                        | Ty::Member(..) => Ty::U32,
                        t => t,
                    });
                    let vis_end = open.last().map_or(n, |&o| close_of(o));
                    binds.push(Binding {
                        name: name.clone(),
                        kind: BindKind::Let,
                        decl: range(&toks[i + 1]),
                        decl_tok: i + 1,
                        vis: (end.min(vis_end), vis_end),
                        ty,
                        annotated,
                        owner: None,
                        header: None,
                    });
                }
            }
            TokKind::Ident(w)
                if w == "for"
                    && !open.is_empty()
                    && (is_stmt_start(toks, i)
                        || (i >= 1
                            && toks[i - 1].kind == TokKind::Const
                            && is_stmt_start(toks, i - 1))) =>
            {
                if let (Some(TokKind::Ident(var)), Some(op)) = (
                    toks.get(i + 1).map(|t| &t.kind),
                    toks.get(i + 2).map(|t| &t.kind),
                ) && matches!(op, TokKind::Lt | TokKind::Colon)
                {
                    let konst = i >= 1 && toks[i - 1].kind == TokKind::Const;
                    // the body: the first `{` outside brackets that is not `const {`, `asm {` or `{:`
                    let mut depth = 0usize;
                    let mut body = None;
                    let mut k = i + 3;
                    while k < n {
                        match toks[k].kind {
                            TokKind::LParen | TokKind::LBracket => depth += 1,
                            TokKind::RParen | TokKind::RBracket => depth = depth.saturating_sub(1),
                            TokKind::Newline | TokKind::Eof if depth == 0 => break,
                            TokKind::LBrace if depth == 0 => {
                                let prev = &toks[k - 1].kind;
                                let lit = toks.get(k + 1).is_some_and(|t| t.kind == TokKind::Colon);
                                if matches!(prev, TokKind::Const | TokKind::Asm) || lit {
                                    // skip the whole block (an unclosed one ends the header)
                                    match pair[k] {
                                        Some(c) => k = c,
                                        None => break,
                                    }
                                } else {
                                    body = Some(k);
                                    break;
                                }
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    let text = |lo: usize, hi: usize| {
                        Cx {
                            env,
                            toks,
                            pair,
                            inline_asm,
                            binds: &[],
                            lenient: true,
                        }
                        .text(lo, hi)
                    };
                    let header_end = body.unwrap_or_else(|| stmt_end(toks, i));
                    let header = if *op == TokKind::Colon {
                        let h = text(i + 3, header_end);
                        match h
                            .split_once("<=")
                            .map(|(l, r)| (l, format!("={}", r.trim())))
                            .or_else(|| h.split_once('<').map(|(l, r)| (l, r.trim().to_string())))
                        {
                            Some((l, r)) => format!("{}..{}", l.trim(), r),
                            None => h,
                        }
                    } else {
                        format!("0..{}", text(i + 3, header_end))
                    };
                    let vis_end = body.map_or(header_end, &close_of);
                    binds.push(Binding {
                        name: var.clone(),
                        kind: if konst {
                            BindKind::ConstFor
                        } else {
                            BindKind::For
                        },
                        decl: range(&toks[i + 1]),
                        decl_tok: i + 1,
                        vis: (i + 1, vis_end),
                        ty: Ty::Int,
                        annotated: false,
                        owner: None,
                        header: Some(header),
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    binds
}

// ---- syntactic context ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BraceKind {
    Fn,
    Asm,
    Struct,
    Union,
    /// `{: Type .f = v }`
    Literal,
    /// `const { }`
    ConstBlock,
    Block,
}

/// What the `{` at token `i` opens.
pub fn brace_kind(toks: &[Tok], i: usize) -> BraceKind {
    if toks.get(i + 1).is_some_and(|t| t.kind == TokKind::Colon) {
        return BraceKind::Literal;
    }
    match i.checked_sub(1).map(|p| &toks[p].kind) {
        Some(TokKind::Const) => return BraceKind::ConstBlock,
        Some(TokKind::Asm) => return BraceKind::Asm,
        _ => {}
    }
    // the segment back to the previous line or block boundary
    let mut j = i;
    while j > 0
        && !matches!(
            toks[j - 1].kind,
            TokKind::Newline | TokKind::LBrace | TokKind::RBrace | TokKind::Semi
        )
    {
        j -= 1;
    }
    match (
        toks.get(j).map(|t| &t.kind),
        toks.get(j + 1).map(|t| &t.kind),
    ) {
        (Some(TokKind::Ident(_)), Some(TokKind::Fn)) => BraceKind::Fn,
        (Some(TokKind::Ident(_)), Some(TokKind::Asm)) => BraceKind::Asm,
        (Some(TokKind::Ident(_)), Some(TokKind::Struct)) => BraceKind::Struct,
        (Some(TokKind::Ident(_)), Some(TokKind::Union)) => BraceKind::Union,
        _ => BraceKind::Block,
    }
}

/// The unclosed `{` before token `ti`, outermost first, with what they open.
pub fn brace_stack(toks: &[Tok], ti: usize) -> Vec<(usize, BraceKind)> {
    let mut st: Vec<(usize, BraceKind)> = Vec::new();
    for i in 0..ti.min(toks.len()) {
        match toks[i].kind {
            TokKind::LBrace => st.push((i, brace_kind(toks, i))),
            TokKind::RBrace => {
                st.pop();
            }
            _ => {}
        }
    }
    st
}

/// A `{: Type ... }` literal that a field initializer at a `.` belongs to.
#[derive(Clone, Debug, PartialEq)]
pub struct LiteralCx {
    pub ty: String,
    /// token of the opening `{`
    pub open: usize,
    /// the fields already given (`.name =`)
    pub set: Vec<String>,
}

/// If the `.` at token `dot` starts a field initializer of a `{: Type ...}`
/// literal (as opposed to a member access inside a value), that literal.
pub fn literal_at(toks: &[Tok], dot: usize) -> Option<LiteralCx> {
    if toks.get(dot)?.kind != TokKind::Dot {
        return None;
    }
    let starts_field = match dot.checked_sub(1).map(|i| &toks[i].kind) {
        Some(TokKind::Comma | TokKind::Newline) => true,
        Some(TokKind::Ident(_)) => {
            dot >= 3
                && toks[dot - 2].kind == TokKind::Colon
                && toks[dot - 3].kind == TokKind::LBrace
        }
        _ => false,
    };
    if !starts_field {
        return None;
    }
    // walk back to the unclosed `{`; an unclosed `(` or `[` first means the
    // dot is inside a value
    let mut depth = [0usize; 3];
    let mut set = Vec::new();
    for i in (0..dot).rev() {
        match toks[i].kind {
            TokKind::RBrace => depth[0] += 1,
            TokKind::RParen => depth[1] += 1,
            TokKind::RBracket => depth[2] += 1,
            TokKind::LParen if depth[1] > 0 => depth[1] -= 1,
            TokKind::LBracket if depth[2] > 0 => depth[2] -= 1,
            TokKind::LParen | TokKind::LBracket => return None,
            TokKind::LBrace if depth[0] > 0 => depth[0] -= 1,
            TokKind::LBrace => {
                if let (Some(c), Some(t)) = (toks.get(i + 1), toks.get(i + 2))
                    && c.kind == TokKind::Colon
                    && let TokKind::Ident(name) = &t.kind
                {
                    set.reverse();
                    return Some(LiteralCx {
                        ty: name.clone(),
                        open: i,
                        set,
                    });
                }
                return None;
            }
            TokKind::Dot
                if depth == [0, 0, 0]
                    && matches!(toks.get(i + 1).map(|t| &t.kind), Some(TokKind::Ident(_)))
                    && toks.get(i + 2).is_some_and(|t| t.kind == TokKind::Assign) =>
            {
                if let TokKind::Ident(n) = &toks[i + 1].kind {
                    set.push(n.clone());
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::Url;

    pub fn file(src: &str) -> FileData {
        FileData::parse(&Url::parse("file:///tmp/t.oak").unwrap(), src)
    }

    /// the type of the expression `expr`, written as a statement in a fn with
    /// the parameters `i` and `j`
    fn ty_of(src: &str, expr: &str) -> String {
        let text = format!("{src}\nprobe_fn fn(i: u32, j: u32) {{\n  {expr}\n}}\n");
        let f = file(&text);
        let inf = Infer::new(Env::new(&f, &[]));
        // the first token of the line after `probe_fn fn(...) {`
        let fnp = f
            .toks
            .iter()
            .position(|t| matches!(&t.kind, TokKind::Ident(n) if n == "probe_fn"))
            .unwrap();
        let br = (fnp..f.toks.len())
            .find(|&k| f.toks[k].kind == TokKind::LBrace)
            .unwrap();
        let lo = br + 2;
        let hi = (lo..f.toks.len())
            .find(|&k| f.toks[k].kind == TokKind::Newline)
            .unwrap();
        inf.expr(lo, hi, lo).ty.to_string()
    }

    const DECLS: &str = "usz union(u32)\nE union(u32) {\n  base: 20\n  _: 8\n  present: 1\n}\nIn struct {\n  x: u8,\n  y: usz,\n}\nC struct {\n  a: u32,\n  in: In,\n  arr: [3 In],\n  p: ptr In,\n  q: [2 ptr In],\n}\nS static C\nA static [4 C]\nP static ptr C\nT static [4 E]\nR static [4 ptr C]\nW static u32\nN const = 4\nmk fn(a: u32) C {\n  return S\n}\nmkp fn() ptr C {\n  return P\n}\nnone fn {\n}\nH static [4 fn(u32) u32]\ncb fn(a: u32) u32 {\n  return a\n}\n";

    /// binary operators bind by the parser's precedence (I7)
    #[test]
    fn precedence() {
        for (e, want) in [
            ("P + i * 2", "ptr C"),
            ("P + N * 2", "ptr C"),
            ("i * 2 + P", "ptr C"),
            ("P - P * 1", "ptr C"),
            ("P - P", "int"),
            ("1 + 2 * 3", "int"),
            ("N << 1 + 1", "int"),
            ("P + 1 == P", "u32"),
            ("(P + i) * 2", "u32"),
        ] {
            assert_eq!(ty_of(DECLS, e), want, "{e}");
        }
    }

    /// `as` binds looser than a prefix operator, tighter than a binary one (I8)
    #[test]
    fn cast_after_unary() {
        for (e, want) in [
            ("deref P as u8", "u8"),
            ("-i as u8", "u8"),
            ("~W as u8", "u8"),
            ("deref (P as ptr u8)", "u8"),
            ("i as ptr C + 1", "ptr C"),
            ("1 + i as ptr C", "ptr C"),
            ("S.p as u32", "u32"),
            ("mkp() as ptr In", "ptr In"),
            ("i as u8 as ptr In", "ptr In"),
        ] {
            assert_eq!(ty_of(DECLS, e), want, "{e}");
        }
    }

    /// a `const { }` block in a `for` header is skipped whole, newlines and all
    #[test]
    fn for_header_skips_const_block() {
        let f = file("f fn {\n  for k < const {\n    4\n  } {\n    let q = k\n  }\n}\n");
        let inf = Infer::new(Env::new(&f, &[]));
        let ks: Vec<usize> = (0..f.toks.len())
            .filter(|&i| matches!(&f.toks[i].kind, TokKind::Ident(n) if n == "k"))
            .collect();
        assert!(inf.visible_has("k", ks[0], ks[1]));
        assert!(!inf.visible_has("k", ks[0] + 1, ks[1]));
        assert!(!inf.visible_has("q", ks[0], ks[1]));
    }

    #[test]
    fn type_matrix() {
        for (e, want) in [
            ("1", "int"),
            ("N", "int"),
            ("W", "u32"),
            ("W + 1", "u32"),
            ("-N", "int"),
            ("~W", "u32"),
            ("i + 1", "u32"),
            ("N + 1", "int"),
            ("$d0", "register"),
            ("S", "C"),
            ("S.a", "u32"),
            ("S.in", "In"),
            ("S.in.y", "usz"),
            ("S.arr", "[3 In]"),
            ("S.arr[1]", "In"),
            ("S.arr[1].x", "u8"),
            ("S.p", "ptr In"),
            ("S.p[0]", "In"),
            ("S.p[0].y", "usz"),
            ("S.q", "[2 ptr In]"),
            ("S.q[1]", "ptr In"),
            ("S.q[1][0].x", "u8"),
            ("A", "[4 C]"),
            ("A[1]", "C"),
            ("A[1].in", "In"),
            ("A[i].arr[j].y", "usz"),
            ("P", "ptr C"),
            ("P[2]", "C"),
            ("P[2].in.x", "u8"),
            ("P + 1", "ptr C"),
            ("1 + P", "ptr C"),
            ("P - P", "int"),
            ("P - 1", "ptr C"),
            ("deref P", "C"),
            ("&S", "ptr C"),
            ("&S.in", "ptr In"),
            ("&A[1]", "ptr C"),
            ("&A[1].in.y", "ptr usz"),
            ("@W", "ptr u32"),
            ("@A", "ptr C"),
            ("@S", "ptr C"),
            ("R", "[4 ptr C]"),
            ("R[0]", "ptr C"),
            ("R[0][1]", "C"),
            ("R[0][1].a", "u32"),
            ("T[1]", "E"),
            ("T[1].base", "E.base"),
            ("mk(1)", "C"),
            ("mkp()", "ptr C"),
            ("mkp()[0].a", "u32"),
            ("none()", "()"),
            ("cb", "fn(u32) u32"),
            ("H", "[4 fn(u32) u32]"),
            ("H[1]", "fn(u32) u32"),
            ("H[1](2)", "u32"),
            ("cb(1)", "u32"),
            ("W as ptr C", "ptr C"),
            ("(W << 12) as ptr E", "ptr E"),
            ("W as u8", "u8"),
            ("(W as ptr C).a", "u32"),
            ("deref (W as ptr u8)", "u8"),
            ("null", "ptr opaque"),
            ("{:C .a = 1}", "C"),
            ("{:E .base = 1}", "E"),
            ("const { 1 << 4 }", "int"),
            ("IMAGE_END!", "u32"),
            ("IMAGE_END! >> 12", "u32"),
            ("S.$size", "int"),
            ("C.$size", "int"),
            ("C.a.$offset", "int"),
            ("C", "C"),
            ("zzz", "?"),
        ] {
            let want = if want == "?" { "?" } else { want };
            assert_eq!(ty_of(DECLS, e), want, "{e}");
        }
    }

    #[test]
    fn locals_params_and_scopes() {
        let src = format!(
            "{DECLS}f fn(c: C, p: ptr In, k: ptr [4 E]) {{\n  let av = 1\n  let b: ptr C = P\n  let d = b\n  let e: E = T[av]\n  let s = S\n  let m = mk(av)\n  {{\n    let av = P\n    let inner = av\n  }}\n  let after = av\n  for i : 0 < 4 {{\n    let q = i\n  }}\n  const for z < 3 {{\n  }}\n}}\n"
        );
        let f = file(&src);
        let inf = Infer::new(Env::new(&f, &[]));
        let get = |name: &str, nth: usize| {
            inf.binds
                .iter()
                .filter(|b| b.name == name)
                .nth(nth)
                .unwrap_or_else(|| panic!("no {name}"))
        };
        assert_eq!(get("c", 0).ty.to_string(), "C");
        assert_eq!(get("c", 0).kind, BindKind::Param);
        assert_eq!(get("p", 0).ty.to_string(), "ptr In");
        assert_eq!(get("k", 0).ty.to_string(), "ptr [4 E]");
        assert_eq!(get("av", 0).ty.to_string(), "int");
        assert_eq!(get("b", 0).ty.to_string(), "ptr C");
        assert!(get("b", 0).annotated);
        assert_eq!(get("d", 0).ty.to_string(), "ptr C");
        assert_eq!(get("e", 0).ty.to_string(), "E");
        assert_eq!(get("s", 0).ty.to_string(), "C");
        assert_eq!(get("m", 0).ty.to_string(), "C");
        // the inner `a` shadows in its block only
        assert_eq!(get("av", 1).ty.to_string(), "ptr C");
        assert_eq!(get("inner", 0).ty.to_string(), "ptr C");
        assert_eq!(get("after", 0).ty.to_string(), "u32");
        assert_eq!(get("i", 0).kind, BindKind::For);
        assert_eq!(get("i", 0).header.as_deref(), Some("0..4"));
        assert_eq!(get("z", 0).kind, BindKind::ConstFor);
        assert_eq!(get("z", 0).header.as_deref(), Some("0..3"));
        assert_eq!(get("q", 0).ty.to_string(), "u32");
        // visibility by token
        let tok_of = |name: &str, nth: usize| {
            f.toks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches!(&t.kind, TokKind::Ident(n) if n == name))
                .nth(nth)
                .unwrap()
                .0
        };
        let vis = |ti: usize| {
            inf.visible(ti)
                .iter()
                .map(|b| b.name.clone())
                .collect::<Vec<_>>()
        };
        // `let after = av`: the `a` there is the outer one
        let after_a = tok_of("after", 0) + 2;
        assert!(vis(after_a).contains(&"av".to_string()));
        let v = inf.visible(after_a);
        assert_eq!(
            v.iter().find(|b| b.name == "av").unwrap().ty.to_string(),
            "int"
        );
        // `inner` is not visible after its block
        assert!(!vis(after_a).contains(&"inner".to_string()));
        // a local is not visible before its own let
        assert!(!vis(tok_of("av", 0)).contains(&"b".to_string()));
        // loop variable only inside the loop
        assert!(!vis(after_a).contains(&"i".to_string()));
    }

    #[test]
    fn fn_params_and_ptr_to_array_field_access() {
        let src =
            format!("{DECLS}f fn(k: ptr [4 E], pp: ptr C) {{\n  k[1].base = 1\n  pp.a = 1\n}}\n");
        let f = file(&src);
        let inf = Infer::new(Env::new(&f, &[]));
        let t = |s: &str, nth: usize| {
            f.toks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches!(&t.kind, TokKind::Ident(n) if n == s))
                .nth(nth)
                .unwrap()
                .0
        };
        // the chain `k[1]` before the dot
        let dot = t("k", 1) + 4;
        assert_eq!(f.toks[dot].kind, TokKind::Dot);
        let ty = inf.chain_before_dot(dot).unwrap();
        assert_eq!(ty.ty.to_string(), "E");
        let dot = t("pp", 1) + 1;
        let ty = inf.chain_before_dot(dot).unwrap();
        assert_eq!(ty.ty.to_string(), "ptr C");
        assert!(!ty.no_dot);
        assert_eq!(inf.members(&ty).len(), 5);
    }

    #[test]
    fn static_pointer_has_no_dot_members() {
        let f = file(&format!("{DECLS}f fn {{\n  P.a = 1\n}}\n"));
        let inf = Infer::new(Env::new(&f, &[]));
        let dot = f.toks.iter().position(|t| t.kind == TokKind::Dot).unwrap();
        let _ = dot;
        let t = inf.expr(0, 0, 0);
        assert_eq!(t.ty, Ty::Unknown);
        let mut inf = inf;
        inf.lenient = false;
        let p = inf.cx().name("P", 0);
        assert!(p.no_dot);
        assert!(inf.members(&p).is_empty());
    }

    #[test]
    fn tolerates_garbage() {
        for src in [
            "f fn {\n  let x = \n  let y = (\n  let z = a[\n  let w: = 1\n  for i\n  for i <\n  let = 2\n",
            "f fn(a: ptr, b: [3, c: ) {\n  let q = a as\n  let r = deref\n",
            "{ { {",
            "} } }",
            "x fn { let a = {:",
        ] {
            let f = file(src);
            let inf = Infer::new(Env::new(&f, &[]));
            for i in 0..f.toks.len() {
                let _ = inf.visible(i);
                let _ = inf.chain_ending_at(i);
                let _ = inf.chain_before_dot(i);
                let _ = inf.expr(i, f.toks.len(), i);
                let _ = literal_at(&f.toks, i);
                let _ = brace_stack(&f.toks, i);
            }
        }
    }

    #[test]
    fn literal_context() {
        let f = file(
            "f fn {\n  x = {:C\n    .a = foo(1, 2),\n    .in = {:In .x = 1, .y = 2},\n    .\n  }\n}\n",
        );
        // the lone dot
        let dots: Vec<usize> = f
            .toks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TokKind::Dot)
            .map(|(i, _)| i)
            .collect();
        let last = *dots.last().unwrap();
        let lit = literal_at(&f.toks, last).unwrap();
        assert_eq!(lit.ty, "C");
        assert_eq!(lit.set, ["a", "in"]);
        // the dot of `.y` is inside the inner literal
        let y = dots[dots.len() - 2];
        let lit = literal_at(&f.toks, y).unwrap();
        assert_eq!(lit.ty, "In");
        assert_eq!(lit.set, ["x"]);
        // `a.b` in a value is not a field start
        let f = file("f fn {\n  x = {:C .a = z.q }\n}\n");
        let d = f.toks.iter().rposition(|t| t.kind == TokKind::Dot).unwrap();
        assert!(literal_at(&f.toks, d).is_none());
    }

    #[test]
    fn brace_kinds() {
        let f = file(
            "S struct {\n a: u32,\n}\nU union(u8) {\n x: 3\n}\nm asm(a) {\n}\nf fn {\n  asm {\n    if 1 {\n    }\n  }\n  let q = {:S .a = 1}\n  let c = const { 1 }\n  if 1 {\n  }\n}\n",
        );
        let kinds: Vec<BraceKind> = f
            .toks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TokKind::LBrace)
            .map(|(i, _)| brace_kind(&f.toks, i))
            .collect();
        use BraceKind::*;
        assert_eq!(
            kinds,
            [
                Struct, Union, Asm, Fn, Asm, Block, Literal, ConstBlock, Block
            ]
        );
    }
}
