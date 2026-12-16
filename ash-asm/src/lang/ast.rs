//! Syntax tree for oak files.

use std::rc::Rc;

use chisel::{Source, Span, Spanned};

#[derive(Debug)]
pub struct File {
    pub source: Rc<Source>,
    pub decls: Vec<Decl>,
}

#[derive(Clone, Debug)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// a type name such as `int` or `str`, an array `[n T]` of `T`, or a pointer `ptr T`, or a fn pointer `fn(A) R`
#[derive(Clone, Debug)]
pub struct TypeRef {
    /// the type itself, or the element type of an array
    pub name: Ident,
    /// the length `n` of an array `[n T]`
    pub len: Option<std::rc::Rc<Expr>>,
    /// the pointee `T` of a pointer `ptr T`, whose `name` is `ptr`
    pub pointee: Option<Box<TypeRef>>,
    /// the signature of a fn pointer type `fn(A, B) R`, whose `name` is `fn`
    /// (for an array, the signature of its elements)
    pub sig: Option<Box<FnSig>>,
    pub span: Span,
}

/// the parameter and result types of a fn pointer type
#[derive(Clone, Debug)]
pub struct FnSig {
    pub params: Vec<TypeRef>,
    pub ret: Option<TypeRef>,
}

impl TypeRef {
    pub fn is_array(&self) -> bool {
        self.len.is_some()
    }
}

#[derive(Debug)]
pub struct Decl {
    pub name: Ident,
    pub kind: DeclKind,
    pub span: Span,
    /// a parse error hit this declaration: `kind` may be incomplete (or an
    /// empty placeholder), so references to it must not be diagnosed
    pub errored: bool,
}

#[derive(Debug)]
pub enum DeclKind {
    Const(DeclConst),
    Static(DeclStatic),
    Union(DeclUnion),
    Struct(DeclStruct),
    Fn(DeclFn),
    Asm(DeclAsm),
}

/// `name const [type] = value`
#[derive(Debug)]
pub struct DeclConst {
    pub ty: Option<TypeRef>,
    pub value: Expr,
}

/// `name fn [(param: Type, ...)] [ReturnType] ["nude"|"thin"] { ... }`
#[derive(Debug)]
pub struct DeclFn {
    /// the `(param: Type, ...)` list; empty when absent
    pub params: Vec<Param>,
    pub ret: Option<TypeRef>,
    /// span of the `"nude"` marker, if present
    pub nude: Option<Span>,
    /// span of the `"thin"` marker, if present: a real function, called
    /// with `call` and ended with `ret`, no arguments, results or frame
    pub thin: Option<Span>,
    pub body: Block,
}

/// `name union(subtype) [{ field: width ... }]`: a newtype over `subtype`
/// (`u8`, `u16`, `u32` or another union); the optional block names bit
/// ranges of it, most significant field first
#[derive(Debug)]
pub struct DeclUnion {
    pub subtype: TypeRef,
    pub fields: Option<Vec<UnionField>>,
}

/// `name struct { field: Type, ... }`: named fields laid out in memory, in
/// order, each at its natural alignment. `name struct(bits) { ... }` makes the
/// struct exactly `bits` bits, padded at the end
#[derive(Debug)]
pub struct DeclStruct {
    pub bits: Option<Expr>,
    pub fields: Vec<StructField>,
}

/// `name: Type`, where the type may be an array `[n T]`
#[derive(Debug)]
pub struct StructField {
    pub name: Ident,
    pub ty: TypeRef,
    pub span: Span,
}

/// `name: width`, where the width is a bit count or `_` for "the rest"
#[derive(Debug)]
pub struct UnionField {
    pub name: Ident,
    pub width: FieldWidth,
    pub span: Span,
}

#[derive(Debug)]
pub enum FieldWidth {
    Bits(Expr),
    /// `_`: whatever bits the other fields leave
    Fill(Span),
}

impl FieldWidth {
    pub fn span(&self) -> &Span {
        match self {
            FieldWidth::Bits(e) => e.span(),
            FieldWidth::Fill(s) => s,
        }
    }
}

/// `name static type [= value]`: storage in memory, `@name` is its address
#[derive(Debug)]
pub struct DeclStatic {
    /// `align(N)`: the static's address is a multiple of `N` (a compile-time int)
    pub align: Option<Expr>,
    pub ty: TypeRef,
    pub init: Option<Expr>,
}

/// `name asm [(arg: Type, ...)] { ... }`, compile-time only
#[derive(Debug)]
pub struct DeclAsm {
    pub params: Vec<Param>,
    pub body: AsmBlock,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Ident,
    /// `None` accepts any value
    pub ty: Option<TypeRef>,
}

#[derive(Debug)]
pub struct Block {
    pub span: Span,
    pub stmts: Vec<Stmt>,
}

#[derive(Debug)]
pub enum Stmt {
    Block(Block),
    /// `name!` or `name!(args)`: expand an asm function
    Macro(MacroCall),
    /// `asm { ... }`: instructions written inline
    Asm(AsmBlock),
    /// `if cond { ... } [else ...]`: tested when the program runs
    If(Box<If<Block>>),
    /// `const if cond { ... } [else ...]`: chosen at compile time, the other
    /// branches emit nothing
    ConstIf(Box<If<Block>>),
    /// `loop { ... }`: repeats the body forever
    Loop { body: Block, span: Span },
    /// `for i : a < b { ... }` (or `<=`; `for i < N` is `for i : 0 < N`): a
    /// runtime counting loop. `i` is a new local starting at `a`; `cond`
    /// (`i < b`, tested before each pass) is re-evaluated every time and `i`
    /// goes up by one after each pass. With `konst` (`const for ...`) the
    /// bounds are compile-time ints and the body is unrolled, `i` a constant
    ForRange {
        var: Ident,
        start: Expr,
        cond: Expr,
        body: Block,
        konst: bool,
        span: Span,
    },
    /// `while cond { ... }`: repeats the body while `cond` holds, tested
    /// before each pass
    While { cond: Expr, body: Block, span: Span },
    /// `break`: leave the innermost `loop`, `while` or runtime `for`
    Break(Span),
    /// `continue`: jump to the next pass of the innermost loop (for a
    /// `const for`, to the end of that copy of the body)
    Continue(Span),
    /// `return [value]`: leave the fn, handing back `value` in `$d0`
    Return { value: Option<Expr>, span: Span },
    /// `match (value) { pattern => arm ... _ => arm }`
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
        span: Span,
    },
    /// `target = value`, e.g. `TABLE[0] = handler`
    Assign {
        target: Expr,
        value: Expr,
        span: Span,
    },
    /// `let name [: type] = value`: a new 4-byte stack slot, only in a plain
    /// `fn`; the annotation fixes the static type of the local
    Let {
        name: Ident,
        ty: Option<TypeRef>,
        value: Expr,
        span: Span,
    },
    /// `target op= value`, e.g. `COUNT += 1`, `FLAGS |= 4`, `x <<= 2`
    OpAssign {
        op: BinOp,
        target: Expr,
        value: Expr,
        span: Span,
    },
    Expr(Expr),
}

/// `pattern => body` inside a `match`
#[derive(Debug)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    /// a `{ block }`, or a single statement wrapped in a block
    pub body: Block,
    pub span: Span,
}

#[derive(Debug)]
pub enum MatchPattern {
    /// a compile-time integer expression
    Value(Expr),
    /// `lo..hi` (half-open) or `lo..=hi` (`inclusive`), compile-time integers
    Range {
        lo: Expr,
        hi: Expr,
        inclusive: bool,
        span: Span,
    },
    /// `_`: every other value
    Default(Span),
}

impl MatchPattern {
    pub fn span(&self) -> &Span {
        match self {
            MatchPattern::Value(e) => e.span(),
            MatchPattern::Range { span, .. } => span,
            MatchPattern::Default(s) => s,
        }
    }
}

/// invocation of an asm function, written `name!(args)`
#[derive(Debug)]
pub struct MacroCall {
    pub name: Ident,
    pub args: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug)]
pub struct AsmBlock {
    pub span: Span,
    pub stmts: Vec<AsmStmt>,
}

#[derive(Debug)]
pub enum AsmStmt {
    Block(AsmBlock),
    /// `name! a, b` or `name!(a, b)`: expand another asm function
    Macro(MacroCall),
    /// `$sp = $fp` or `$fp = SIZE + 1`: move into a register
    Assign {
        dst: Expr,
        value: Expr,
        span: Span,
    },
    If(Box<If<AsmBlock>>),
    /// `mov $d0, v`
    Insn {
        mnemonic: Ident,
        operands: Vec<Expr>,
        span: Span,
    },
    /// `report v "message"`: builtin, never returns, raises a compile error
    Report {
        args: Vec<Expr>,
        span: Span,
    },
}

/// `if cond body [else if ... | else body]`, over either block flavour
#[derive(Debug)]
pub struct If<B> {
    pub span: Span,
    pub cond: Expr,
    pub then: B,
    pub otherwise: Option<Else<B>>,
}

#[derive(Debug)]
pub enum Else<B> {
    If(Box<If<B>>),
    Block(B),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
    /// `*ptr`: a runtime load through a pointer
    Deref,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug)]
pub enum Expr {
    Int {
        value: u64,
        span: Span,
    },
    Str {
        value: String,
        span: Span,
    },
    Name(Ident),
    /// `@name`: the address of a static
    AddrOf {
        name: Ident,
        span: Span,
    },
    /// `&place`: a pointer to a static, or an element or field of one
    Ref {
        place: Box<Expr>,
        span: Span,
    },
    /// `$pc`, `$d0`; a bare `$` has an empty name
    Register {
        name: String,
        span: Span,
    },
    Unary {
        op: UnOp,
        operand: Box<Expr>,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    /// `base[index]`
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
    /// `v.len`, or a compile-time property `T.$size` (`name` then starts with `$`)
    Field {
        base: Box<Expr>,
        name: Ident,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        span: Span,
    },
    /// `[expr]`, a memory operand
    Mem {
        inner: Box<Expr>,
        span: Span,
    },
    /// `NAME!` or `NAME!(args)` as a value, e.g. `TEXT_START!`
    Macro(MacroCall),
    /// `{: Type .field = value, ... }`
    Literal {
        ty: Ident,
        fields: Vec<FieldInit>,
        span: Span,
    },
    /// `asm { ... }` as a value: whatever is in `$d0` when the block ends
    Asm {
        block: AsmBlock,
        span: Span,
    },
    /// `const { expr }`: a compile-time or link-time expression
    ConstBlock {
        expr: Box<Expr>,
        span: Span,
    },
    /// `expr as ptr T`, `expr as u8`: reinterpret a word, no code at runtime
    /// except that `u8`/`u16` cut the value to size
    Cast {
        expr: Box<Expr>,
        ty: TypeRef,
        span: Span,
    },
    /// `v: int`, only valid as an `if` condition
    TypeTest {
        expr: Box<Expr>,
        ty: TypeRef,
        span: Span,
    },
}

/// `.name = value` inside a literal
#[derive(Debug)]
pub struct FieldInit {
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
}

impl Spanned for Ident {
    fn span(&self) -> &Span {
        &self.span
    }
}

impl Spanned for Expr {
    fn span(&self) -> &Span {
        match self {
            Expr::Name(i) => &i.span,
            Expr::Macro(m) => &m.span,
            Expr::Int { span, .. }
            | Expr::Str { span, .. }
            | Expr::AddrOf { span, .. }
            | Expr::Ref { span, .. }
            | Expr::Register { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Field { span, .. }
            | Expr::Index { span, .. }
            | Expr::Call { span, .. }
            | Expr::Mem { span, .. }
            | Expr::Literal { span, .. }
            | Expr::Asm { span, .. }
            | Expr::ConstBlock { span, .. }
            | Expr::Cast { span, .. }
            | Expr::TypeTest { span, .. } => span,
        }
    }
}
