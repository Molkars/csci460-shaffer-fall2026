//! Recursive descent parser with error recovery.
//!
//! Every problem is pushed onto `Parser::diags`; parsing continues so one run
//! reports as much as possible. Functions return `Err(Abort)` once they have
//! reported an error and cannot build a node; the nearest *sync point* (a
//! statement loop or the top level) then skips to the end of the line.
//!
//! Statements, instructions and declarations each live on their own line; a
//! newline or `;` ends one, and so does a closing `}` or end of file.

use std::rc::Rc;

use chisel::{Diagnostic, Source, Span, Spanned};

use super::ast::*;
use super::lexer::{Tok, TokKind, lex};

/// An empty declaration of the kind `keyword` introduces, standing in for one
/// that failed to parse so that other declarations can still refer to it.
fn placeholder(keyword: &TokKind, at: &Span) -> Option<DeclKind> {
    let ty = || TypeRef {
        name: Ident {
            name: "u32".into(),
            span: at.clone(),
        },
        len: None,
        pointee: None,
        sig: None,
        span: at.clone(),
    };
    Some(match keyword {
        TokKind::Fn => DeclKind::Fn(DeclFn {
            params: Vec::new(),
            ret: None,
            nude: None,
            thin: None,
            body: Block {
                span: at.clone(),
                stmts: Vec::new(),
            },
        }),
        TokKind::Const => DeclKind::Const(DeclConst {
            ty: None,
            value: Expr::Int {
                value: 0,
                span: at.clone(),
            },
        }),
        TokKind::Union => DeclKind::Union(DeclUnion {
            subtype: ty(),
            fields: None,
        }),
        TokKind::Struct => DeclKind::Struct(DeclStruct {
            bits: None,
            fields: Vec::new(),
        }),
        TokKind::Static => DeclKind::Static(DeclStatic {
            align: None,
            ty: ty(),
            init: None,
        }),
        TokKind::Asm => DeclKind::Asm(DeclAsm {
            params: Vec::new(),
            body: AsmBlock {
                span: at.clone(),
                stmts: Vec::new(),
            },
        }),
        _ => return None,
    })
}

/// words that cannot be used as a name. The lexer yields the first group as
/// plain identifiers, the rest are token kinds of their own.
pub const RESERVED: &[&str] = &[
    "loop", "for", "while", "break", "continue", "return", "let", "match", "deref", "if", "else",
    "const", "as",
];

/// An error was already reported; the caller must recover.
#[derive(Debug)]
struct Abort;

type PR<T> = Result<T, Abort>;

pub struct Parsed {
    pub file: File,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse_file(source: Rc<Source>) -> Parsed {
    let mut diags = Vec::new();
    let toks = lex(&source, &mut diags);
    parse_toks(source, toks, diags)
}

/// Parse tokens already lexed from `source`, e.g. a run of a file's tokens
/// (end it with an `Eof`). `diags` are the lexer's.
pub fn parse_toks(source: Rc<Source>, toks: Vec<Tok>, diags: Vec<Diagnostic>) -> Parsed {
    let mut p = Parser {
        toks,
        pos: 0,
        nest: 0,
        diags,
    };
    let decls = p.file();
    Parsed {
        file: File { source, decls },
        diagnostics: p.diags,
    }
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    /// inside `(` or `[`: newlines are insignificant
    nest: usize,
    diags: Vec<Diagnostic>,
}

impl Parser {
    // ---- token cursor ----

    fn peek(&self) -> &Tok {
        &self.toks[self.pos]
    }

    fn kind(&self) -> &TokKind {
        &self.peek().kind
    }

    fn is(&self, k: &TokKind) -> bool {
        self.kind() == k
    }

    fn bump(&mut self) -> Tok {
        let t = self.toks[self.pos].clone();
        if t.kind != TokKind::Eof {
            self.pos += 1;
        }
        self.skip_nested_newlines();
        t
    }

    fn skip_nested_newlines(&mut self) {
        while self.nest > 0 && self.is(&TokKind::Newline) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, k: &TokKind) -> Option<Tok> {
        self.is(k).then(|| self.bump())
    }

    fn enter_nest(&mut self) {
        self.nest += 1;
        self.skip_nested_newlines();
    }

    fn leave_nest(&mut self) {
        self.nest = self.nest.saturating_sub(1);
    }

    // ---- diagnostics ----

    fn error(&mut self, span: &Span, title: impl Into<String>) {
        self.diags
            .push(Diagnostic::new().title(title).highlight(span));
    }

    fn error_note(&mut self, span: &Span, title: impl Into<String>, note: impl Into<String>) {
        self.diags
            .push(Diagnostic::new().title(title).highlight(span).note(note));
    }

    fn unexpected<T>(&mut self, expected: &str) -> PR<T> {
        let t = self.peek().clone();
        self.error(&t.span, format!("expected {expected}, found {}", t.kind));
        Err(Abort)
    }

    fn expect(&mut self, k: &TokKind) -> PR<Tok> {
        if self.is(k) {
            Ok(self.bump())
        } else {
            self.unexpected(&k.to_string())
        }
    }

    fn expect_ident(&mut self, what: &str) -> PR<Ident> {
        match self.kind().clone() {
            TokKind::Ident(name) if RESERVED.contains(&name.as_str()) => {
                self.reserved_error(&name);
                Err(Abort)
            }
            TokKind::Ident(name) => {
                let span = self.bump().span;
                Ok(Ident { name, span })
            }
            _ => self.unexpected(what),
        }
    }

    fn reserved_error(&mut self, name: &str) {
        let span = self.peek().span.clone();
        self.error_note(
            &span,
            format!("`{name}` is a keyword and cannot be used as a name"),
            format!("keywords: {}", RESERVED.join(" ")),
        );
    }

    /// skip newlines, as after a binary operator
    fn skip_newlines(&mut self) {
        while self.is(&TokKind::Newline) {
            self.pos += 1;
        }
    }

    // ---- recovery ----

    fn at_terminator(&self) -> bool {
        matches!(
            self.kind(),
            TokKind::Newline | TokKind::Semi | TokKind::RBrace | TokKind::Eof
        )
    }

    fn skip_terminators(&mut self) {
        while matches!(self.kind(), TokKind::Newline | TokKind::Semi) {
            self.bump();
        }
    }

    /// Skip a balanced `{ ... }` starting at the current `{`.
    fn skip_braces(&mut self) {
        let mut depth = 0usize;
        loop {
            match self.kind() {
                TokKind::LBrace => depth += 1,
                TokKind::RBrace => depth = depth.saturating_sub(1),
                TokKind::Eof => return,
                _ => {}
            }
            self.bump();
            if depth == 0 {
                return;
            }
        }
    }

    /// Resynchronize after an error: skip to the end of the line, hopping
    /// over whole `{}` groups, and consume the terminator. A `}` or EOF is
    /// left for the enclosing block to handle.
    fn sync(&mut self) {
        self.nest = 0;
        loop {
            match self.kind() {
                TokKind::Newline | TokKind::Semi => {
                    self.bump();
                    return;
                }
                TokKind::RBrace | TokKind::Eof => return,
                TokKind::LBrace => self.skip_braces(),
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// End of a statement: newline, `;`, or a closing `}` / EOF (not consumed).
    /// Anything else is reported and aborts the item, so the caller drops it
    /// and the nearest sync point skips the rest of the line.
    fn end_stmt(&mut self) -> PR<()> {
        match self.kind() {
            TokKind::Newline | TokKind::Semi => {
                self.bump();
            }
            TokKind::RBrace | TokKind::Eof => {}
            other => {
                let msg = format!("expected end of line or `;`, found {other}");
                let span = self.peek().span.clone();
                self.error_note(&span, msg, "each statement must be on its own line");
                return Err(Abort);
            }
        }
        Ok(())
    }

    // ---- file & declarations ----

    /// `SOF (DECL)* EOF`
    fn file(&mut self) -> Vec<Decl> {
        let mut decls = Vec::new();
        loop {
            self.skip_terminators();
            match self.kind() {
                TokKind::Eof => break,
                TokKind::RBrace => {
                    let span = self.bump().span;
                    self.error(&span, "unmatched `}`");
                }
                _ => {
                    let before = self.pos;
                    match self.decl() {
                        Ok(d) => decls.push(d),
                        Err(Abort) => self.sync(),
                    }
                    if self.pos == before {
                        self.bump();
                    }
                }
            }
        }
        decls
    }

    /// `name fn ["nude"] block | name const [type] = value | name asm [(params)] asm-block`
    ///
    /// Once the name and kind are known the declaration is always returned; if
    /// anything in it went wrong it is marked `errored`, with a placeholder
    /// body when it could not be parsed at all.
    fn decl(&mut self) -> PR<Decl> {
        let name = match self.kind() {
            TokKind::Ident(_) => self.expect_ident("a declaration name")?,
            _ => {
                let t = self.peek().clone();
                self.error_note(
                    &t.span,
                    format!("expected a declaration name, found {}", t.kind),
                    "declarations look like `name fn { }`, `name const = value` or `name asm { }`",
                );
                return Err(Abort);
            }
        };

        let diags = self.diags.len();
        let keyword = self.kind().clone();
        let parsed = self.decl_kind(&name);
        let end = self.toks[self.pos.saturating_sub(1)].span.clone();
        let span = name.span.through(&end);
        let mut errored = parsed.is_err();
        let kind = match parsed {
            Ok(k) => k,
            Err(Abort) => match placeholder(&keyword, &name.span) {
                Some(k) => k,
                None => return Err(Abort),
            },
        };
        if !errored && self.end_stmt().is_err() {
            errored = true;
        }
        if errored {
            self.sync();
        }
        // an fn with a bad statement is still worth checking; the rest is not
        errored |= self.diags.len() > diags && !matches!(kind, DeclKind::Fn(_));
        Ok(Decl {
            name,
            kind,
            span,
            errored,
        })
    }

    fn decl_kind(&mut self, name: &Ident) -> PR<DeclKind> {
        let kind = match self.kind() {
            TokKind::Fn => {
                self.bump();
                let mut params = Vec::new();
                if self.is(&TokKind::LParen) {
                    params = self.params()?;
                }
                let ret = if matches!(
                    self.kind(),
                    TokKind::Ident(_) | TokKind::LBracket | TokKind::Fn
                ) {
                    Some(self.type_ref()?)
                } else {
                    None
                };
                let mut nude = None;
                let mut thin = None;
                if let TokKind::Str(s) = self.kind().clone() {
                    let span = self.bump().span;
                    if s == "nude" {
                        nude = Some(span);
                    } else if s == "thin" {
                        thin = Some(span);
                    } else {
                        self.error(&span, "unknown fn attribute, expected \"nude\" or \"thin\"");
                    }
                }
                DeclKind::Fn(DeclFn {
                    params,
                    ret,
                    nude,
                    thin,
                    body: self.block()?,
                })
            }
            TokKind::Const => {
                self.bump();
                let ty = if self.is(&TokKind::Assign) {
                    None
                } else {
                    Some(self.type_ref()?)
                };
                self.expect(&TokKind::Assign)?;
                DeclKind::Const(DeclConst {
                    ty,
                    value: self.expr()?,
                })
            }
            TokKind::Union => {
                self.bump();
                self.expect(&TokKind::LParen)?;
                let subtype = self.type_ref()?;
                self.expect(&TokKind::RParen)?;
                // the block is optional: a bare `union(u32)` is just a newtype
                let fields = if self.is(&TokKind::LBrace) {
                    Some(self.braced(Self::union_field)?.1)
                } else {
                    None
                };
                DeclKind::Union(DeclUnion { subtype, fields })
            }
            TokKind::Struct => {
                self.bump();
                let bits = if self.eat(&TokKind::LParen).is_some() {
                    let e = self.expr()?;
                    self.expect(&TokKind::RParen)?;
                    Some(e)
                } else {
                    None
                };
                DeclKind::Struct(DeclStruct {
                    bits,
                    fields: self.braced(Self::struct_field)?.1,
                })
            }
            TokKind::Static => {
                self.bump();
                let align = if matches!(self.kind(), TokKind::Ident(n) if n == "align")
                    && self
                        .toks
                        .get(self.pos + 1)
                        .is_some_and(|t| t.kind == TokKind::LParen)
                {
                    self.bump();
                    self.bump();
                    let e = self.expr()?;
                    self.expect(&TokKind::RParen)?;
                    Some(e)
                } else {
                    None
                };
                let ty = self.type_ref()?;
                let init = match self.eat(&TokKind::Assign) {
                    Some(_) => Some(self.expr()?),
                    None => None,
                };
                DeclKind::Static(DeclStatic { align, ty, init })
            }
            TokKind::Asm => {
                self.bump();
                let params = if self.is(&TokKind::LParen) {
                    self.params()?
                } else {
                    Vec::new()
                };
                DeclKind::Asm(DeclAsm {
                    params,
                    body: self.asm_block()?,
                })
            }
            _ => {
                let t = self.peek().clone();
                let msg = format!(
                    "expected `fn`, `const`, `static`, `union`, `struct` or `asm` after `{}`, found {}",
                    name.name, t.kind
                );
                self.error(&t.span, msg);
                return Err(Abort);
            }
        };
        Ok(kind)

    }

    /// `name: width` inside a union block
    fn union_field(&mut self) -> PR<UnionField> {
        let name = self.expect_ident("a field name")?;
        self.expect(&TokKind::Colon)?;
        let width = match self.kind().clone() {
            TokKind::Ident(n) if n == "_" => FieldWidth::Fill(self.bump().span),
            _ => FieldWidth::Bits(self.expr()?),
        };
        let span = name.span.through(width.span());
        // commas are optional, like between struct fields
        if self.eat(&TokKind::Comma).is_none() || self.at_terminator() {
            self.end_stmt()?;
        }
        Ok(UnionField { name, width, span })
    }

    /// `name: Type`, followed by a comma, a newline or the closing brace
    fn struct_field(&mut self) -> PR<StructField> {
        let name = self.expect_ident("a field name")?;
        self.expect(&TokKind::Colon)?;
        let ty = self.type_ref()?;
        let span = name.span.through(&ty.span);
        // `a: u8, b: u8` on one line is fine, so is a trailing comma
        if self.eat(&TokKind::Comma).is_none() || self.at_terminator() {
            self.end_stmt()?;
        }
        Ok(StructField { name, ty, span })
    }

    /// `name | [len name] | ptr T | fn(A, B) R`
    fn type_ref(&mut self) -> PR<TypeRef> {
        if let Some(open) = self.eat(&TokKind::LBracket) {
            self.enter_nest();
            let len = self.expr()?;
            // `[n fn(A) R]`: an array of fn pointers
            let (name, pointee, sig) = if self.is(&TokKind::Fn) {
                let t = self.fn_type()?;
                (t.name, None, t.sig)
            } else {
                let name = self.expect_ident("an element type name")?;
                // `[n ptr T]`: an array of pointers, `name` is `ptr`
                let pointee = if name.name == "ptr" {
                    Some(Box::new(self.type_ref()?))
                } else {
                    None
                };
                (name, pointee, None)
            };
            self.leave_nest();
            let close = self.expect(&TokKind::RBracket)?;
            return Ok(TypeRef {
                name,
                len: Some(std::rc::Rc::new(len)),
                pointee,
                sig,
                span: open.span.through(&close.span),
            });
        }
        if self.is(&TokKind::Fn) {
            return self.fn_type();
        }
        let name = self.expect_ident("a type name")?;
        if name.name == "ptr" {
            // `ptr T`: a pointer to a `T`
            let pointee = self.type_ref()?;
            return Ok(TypeRef {
                span: name.span.through(&pointee.span),
                name,
                len: None,
                pointee: Some(Box::new(pointee)),
                sig: None,
            });
        }
        Ok(TypeRef {
            span: name.span.clone(),
            name,
            len: None,
            pointee: None,
            sig: None,
        })
    }

    /// `fn(A, B) R`: a pointer to a fn, the result type is optional
    fn fn_type(&mut self) -> PR<TypeRef> {
        let kw = self.expect(&TokKind::Fn)?;
        self.expect(&TokKind::LParen)?;
        self.enter_nest();
        let mut params = Vec::new();
        while !self.is(&TokKind::RParen) {
            params.push(self.type_ref()?);
            if self.eat(&TokKind::Comma).is_none() {
                break;
            }
        }
        self.leave_nest();
        let close = self.expect(&TokKind::RParen)?;
        let mut span = kw.span.through(&close.span);
        let ret = if matches!(
            self.kind(),
            TokKind::Ident(_) | TokKind::LBracket | TokKind::Fn
        ) {
            let r = self.type_ref()?;
            span = span.through(&r.span);
            Some(r)
        } else {
            None
        };
        Ok(TypeRef {
            name: Ident {
                name: "fn".into(),
                span: kw.span.clone(),
            },
            len: None,
            pointee: None,
            sig: Some(Box::new(FnSig { params, ret })),
            span,
        })
    }

    /// `(name: Type, ...)`
    fn params(&mut self) -> PR<Vec<Param>> {
        self.expect(&TokKind::LParen)?;
        self.enter_nest();
        let mut params = Vec::new();
        while !self.is(&TokKind::RParen) {
            let name = self.expect_ident("a parameter name")?;
            let ty = match self.eat(&TokKind::Colon) {
                Some(_) => Some(self.type_ref()?),
                None => None,
            };
            params.push(Param { name, ty });
            if self.eat(&TokKind::Comma).is_none() {
                break;
            }
        }
        self.leave_nest();
        self.expect(&TokKind::RParen)?;
        Ok(params)
    }

    // ---- blocks & statements ----

    /// `{ item* }` where `item` parses one line-delimited entry and consumes
    /// its own terminator. Errors inside an item are recovered here.
    fn braced<T>(&mut self, item: fn(&mut Self) -> PR<T>) -> PR<(Span, Vec<T>)> {
        let open = self.expect(&TokKind::LBrace)?;
        let mut items = Vec::new();
        loop {
            self.skip_terminators();
            match self.kind() {
                TokKind::RBrace => {
                    let close = self.bump();
                    return Ok((open.span.through(&close), items));
                }
                TokKind::Eof => {
                    let eof = self.peek().clone();
                    self.error_note(
                        &open.span,
                        "unclosed `{`",
                        "expected a matching `}` before the end of the file",
                    );
                    return Ok((open.span.through(&eof), items));
                }
                _ => {
                    let before = self.pos;
                    match item(self) {
                        Ok(i) => items.push(i),
                        Err(Abort) => self.sync(),
                    }
                    if self.pos == before {
                        self.bump();
                    }
                }
            }
        }
    }

    fn block(&mut self) -> PR<Block> {
        let (span, stmts) = self.braced(Self::stmt)?;
        Ok(Block { span, stmts })
    }

    fn stmt(&mut self) -> PR<Stmt> {
        // a reserved word used like a name: `while = 1`, `return.x`
        if let TokKind::Ident(n) = self.kind().clone()
            && RESERVED.contains(&n.as_str())
            && self.toks.get(self.pos + 1).is_some_and(|t| {
                matches!(t.kind, TokKind::Assign | TokKind::PlusAssign | TokKind::Dot)
            })
        {
            self.reserved_error(&n);
            return Err(Abort);
        }
        let stmt = match self.kind() {
            TokKind::LBrace => Stmt::Block(self.block()?),
            TokKind::If => Stmt::If(Box::new(self.if_chain(Self::block)?)),
            TokKind::Const if self.peek_at_is_if() => {
                self.bump();
                Stmt::ConstIf(Box::new(self.if_chain(Self::block)?))
            }
            TokKind::Else => return self.stray_else(),
            TokKind::Asm => {
                self.bump();
                Stmt::Asm(self.asm_block()?)
            }
            // these words are reserved: see `RESERVED`
            TokKind::Ident(n) if n == "loop" => {
                let kw = self.bump();
                let body = self.block()?;
                let span = kw.span.through(&body.span);
                Stmt::Loop { body, span }
            }
            TokKind::Ident(n) if n == "while" => {
                let kw = self.bump();
                let cond = self.expr()?;
                let body = self.block()?;
                let span = kw.span.through(&body.span);
                Stmt::While { cond, body, span }
            }
            TokKind::Ident(n) if n == "for" => {
                let kw = self.bump();
                self.for_stmt(kw.span, false)?
            }
            TokKind::Const
                if self
                    .toks
                    .get(self.pos + 1)
                    .is_some_and(|t| matches!(&t.kind, TokKind::Ident(n) if n == "for")) =>
            {
                let kw = self.bump();
                self.bump();
                self.for_stmt(kw.span, true)?
            }
            TokKind::Ident(n) if n == "let" => {
                let kw = self.bump();
                let name = self.expect_ident("a name after `let`")?;
                let ty = if self.is(&TokKind::Colon) {
                    self.bump();
                    Some(self.type_ref()?)
                } else {
                    None
                };
                self.expect(&TokKind::Assign)?;
                let value = self.expr()?;
                let span = kw.span.through(value.span());
                Stmt::Let { name, ty, value, span }
            }
            TokKind::Ident(n) if n == "break" => {
                Stmt::Break(self.bump().span)
            }
            TokKind::Ident(n) if n == "continue" => {
                Stmt::Continue(self.bump().span)
            }
            TokKind::Ident(n) if n == "return" => {
                let kw = self.bump();
                if matches!(
                    self.kind(),
                    TokKind::Newline | TokKind::Semi | TokKind::RBrace | TokKind::Eof
                ) {
                    Stmt::Return {
                        value: None,
                        span: kw.span,
                    }
                } else {
                    let value = self.expr()?;
                    let span = kw.span.through(value.span());
                    Stmt::Return {
                        value: Some(value),
                        span,
                    }
                }
            }
            // `match (`: unlike the others `(` starts the statement here
            TokKind::Ident(n) if n == "match" => self.match_stmt()?,
            TokKind::Ident(_) if self.peek_is_bang() => Stmt::Macro(self.macro_call(false)?),
            _ => {
                let e = self.expr()?;
                if self.eat(&TokKind::Assign).is_some() {
                    let value = self.expr()?;
                    let span = e.span().through(value.span());
                    Stmt::Assign {
                        target: e,
                        value,
                        span,
                    }
                } else if let Some(op) = self.compound_op().or_else(|| {
                    self.is(&TokKind::PlusAssign).then_some(BinOp::Add)
                }) {
                    // `+=` is one token, the others are an operator and an
                    // adjacent `=`
                    self.bump();
                    if op != BinOp::Add {
                        self.bump();
                    }
                    let value = self.expr()?;
                    let span = e.span().through(value.span());
                    Stmt::OpAssign {
                        op,
                        target: e,
                        value,
                        span,
                    }
                } else {
                    Stmt::Expr(e)
                }
            }
        };
        self.end_stmt()?;
        Ok(stmt)
    }

    /// the rest of a `for` after the keyword (`const for` when `konst`)
    fn for_stmt(&mut self, kw: Span, konst: bool) -> PR<Stmt> {
        let var = self.expect_ident("a loop variable name after `for`")?;
        let (start, op) = if self.eat(&TokKind::Colon).is_some() {
            // `a` stops before a comparison, so `a < b` is not read as one
            let start = self.binary(5)?;
            let op = match self.kind() {
                TokKind::Lt => BinOp::Lt,
                TokKind::Le => BinOp::Le,
                _ => return self.unexpected("`<` or `<=` in a `for i : a < b` loop"),
            };
            self.bump();
            (start, op)
        } else {
            self.expect(&TokKind::Lt)?;
            (Expr::Int { value: 0, span: var.span.clone() }, BinOp::Lt)
        };
        let end = self.expr()?;
        let body = self.block()?;
        let span = kw.through(&body.span);
        let cond = Expr::Binary {
            op,
            span: var.span.through(end.span()),
            lhs: Box::new(Expr::Name(var.clone())),
            rhs: Box::new(end),
        };
        Ok(Stmt::ForRange { var, start, cond, body, konst, span })
    }

    /// the token after the current one is `if`
    fn peek_at_is_if(&self) -> bool {
        self.toks
            .get(self.pos + 1)
            .is_some_and(|t| t.kind == TokKind::If)
    }

    /// `match value { pattern => arm ... }`; the value is any expression
    /// (`(asm { ... })` and a bare `asm { ... }` included), the arms are
    /// checked by the compiler
    fn match_stmt(&mut self) -> PR<Stmt> {
        let kw = self.bump();
        let scrutinee = self.expr()?;
        let (span, arms) = self.braced(Self::match_arm)?;
        Ok(Stmt::Match {
            scrutinee,
            arms,
            span: kw.span.through(&span),
        })
    }

    /// is the cursor at the `..` of a range (two adjacent dots)?
    fn at_dotdot(&self) -> bool {
        self.is(&TokKind::Dot)
            && self.toks.get(self.pos + 1).is_some_and(|t| {
                t.kind == TokKind::Dot && t.span.start.index == self.peek().span.end.index
            })
    }

    /// `pattern => stmt` or `pattern => { block }`
    fn match_arm(&mut self) -> PR<MatchArm> {
        let pattern = match self.kind() {
            TokKind::Ident(n) if n == "_" => MatchPattern::Default(self.bump().span),
            _ => {
                let lo = self.expr()?;
                if self.at_dotdot() {
                    self.bump();
                    self.bump();
                    let inclusive = self.is(&TokKind::Assign)
                        && self.peek().span.start.index == self.toks[self.pos - 1].span.end.index;
                    if inclusive {
                        self.bump();
                    }
                    let hi = self.expr()?;
                    let span = lo.span().through(hi.span());
                    MatchPattern::Range {
                        lo,
                        hi,
                        inclusive,
                        span,
                    }
                } else {
                    MatchPattern::Value(lo)
                }
            }
        };
        self.expect(&TokKind::FatArrow)?;
        let start = self.peek().span.clone();
        let body = if self.is(&TokKind::LBrace) {
            let b = self.block()?;
            self.end_stmt()?;
            b
        } else {
            let stmt = self.stmt()?;
            // the span of the statement, without its terminator
            let mut last = self.pos - 1;
            while last > 0 && matches!(self.toks[last].kind, TokKind::Newline | TokKind::Semi) {
                last -= 1;
            }
            let span = start.through(&self.toks[last].span);
            Block {
                span,
                stmts: vec![stmt],
            }
        };
        let span = pattern.span().through(&body.span);
        Ok(MatchArm {
            pattern,
            body,
            span,
        })
    }

    /// is the token after the current one a `!`?
    fn peek_is_bang(&self) -> bool {
        self.toks
            .get(self.pos + 1)
            .is_some_and(|t| t.kind == TokKind::Bang)
    }

    /// `name!`, `name!(a, b)` and, when `bare_operands` (inside asm),
    /// `name! a, b`
    fn macro_call(&mut self, bare_operands: bool) -> PR<MacroCall> {
        let name = self.expect_ident("a macro name")?;
        let bang = self.expect(&TokKind::Bang)?;
        let mut span = name.span.through(&bang);
        let mut args = Vec::new();
        if self.is(&TokKind::LParen) {
            let (a, close) = self.call_args()?;
            args = a;
            span = span.through(&close);
        } else if bare_operands && !self.at_terminator() {
            loop {
                let e = self.expr()?;
                span = span.through(&e.span().clone());
                args.push(e);
                if self.eat(&TokKind::Comma).is_none() {
                    break;
                }
            }
        }
        Ok(MacroCall { name, args, span })
    }

    /// `(a, b, ...)`, returns the arguments and the closing paren
    fn call_args(&mut self) -> PR<(Vec<Expr>, Tok)> {
        self.expect(&TokKind::LParen)?;
        self.enter_nest();
        let mut args = Vec::new();
        while !self.is(&TokKind::RParen) {
            args.push(self.expr()?);
            if self.eat(&TokKind::Comma).is_none() {
                break;
            }
        }
        self.leave_nest();
        let close = self.expect(&TokKind::RParen)?;
        Ok((args, close))
    }

    fn stray_else<T>(&mut self) -> PR<T> {
        let span = self.peek().span.clone();
        self.error_note(
            &span,
            "`else` without a matching `if`",
            "`else` must be on the same line as the closing `}` of the `if`",
        );
        Err(Abort)
    }

    /// `if cond body (else if ... | else body)?`
    fn if_chain<B>(&mut self, body: fn(&mut Self) -> PR<B>) -> PR<If<B>> {
        let kw = self.expect(&TokKind::If)?;
        let cond = self.condition()?;
        let then = body(self)?;
        let mut end = self.toks[self.pos - 1].span.clone();
        let otherwise = if self.eat(&TokKind::Else).is_some() {
            if self.is(&TokKind::If) {
                let inner = self.if_chain(body)?;
                end = inner.span.clone();
                Some(Else::If(Box::new(inner)))
            } else {
                let b = body(self)?;
                end = self.toks[self.pos - 1].span.clone();
                Some(Else::Block(b))
            }
        } else {
            None
        };
        Ok(If {
            span: kw.span.through(&end),
            cond,
            then,
            otherwise,
        })
    }

    /// an expression, or a type test `expr: Type`
    fn condition(&mut self) -> PR<Expr> {
        let e = self.expr()?;
        if self.eat(&TokKind::Colon).is_some() {
            let ty = self.type_ref()?;
            let span = e.span().through(&ty.name);
            return Ok(Expr::TypeTest {
                expr: Box::new(e),
                ty,
                span,
            });
        }
        Ok(e)
    }

    // ---- asm blocks ----

    fn asm_block(&mut self) -> PR<AsmBlock> {
        let (span, stmts) = self.braced(Self::asm_stmt)?;
        Ok(AsmBlock { span, stmts })
    }

    fn asm_stmt(&mut self) -> PR<AsmStmt> {
        let stmt = match self.kind().clone() {
            TokKind::LBrace => AsmStmt::Block(self.asm_block()?),
            TokKind::Const if self.peek_at_is_if() => {
                self.bump();
                AsmStmt::If(Box::new(self.if_chain(Self::asm_block)?))
            }
            TokKind::If => {
                let span = self.peek().span.clone();
                self.error_note(
                    &span,
                    "`if` is not allowed in an asm block",
                    "asm blocks are expanded at compile time, use `const if`",
                );
                return Err(Abort);
            }
            TokKind::Else => return self.stray_else(),
            TokKind::Reg(_) => {
                let dst = self.expr()?;
                self.expect(&TokKind::Assign)?;
                let value = self.expr()?;
                let span = dst.span().through(value.span());
                AsmStmt::Assign { dst, value, span }
            }
            TokKind::Ident(name) if name == "report" => {
                let kw = self.bump();
                let mut args = Vec::new();
                let mut span = kw.span;
                // space separated: `report v "message"`
                while !self.at_terminator() {
                    let e = self.expr()?;
                    span = span.through(&e.span().clone());
                    args.push(e);
                }
                if args.is_empty() {
                    self.error(&span, "`report` needs at least a message");
                }
                AsmStmt::Report { args, span }
            }
            TokKind::Ident(_) if self.peek_is_bang() => AsmStmt::Macro(self.macro_call(true)?),
            TokKind::Ident(_) => {
                let mnemonic = self.expect_ident("an instruction")?;
                let mut operands = Vec::new();
                let mut span = mnemonic.span.clone();
                if !self.at_terminator() {
                    loop {
                        let e = self.expr()?;
                        span = span.through(&e.span().clone());
                        operands.push(e);
                        if self.eat(&TokKind::Comma).is_none() {
                            break;
                        }
                    }
                }
                AsmStmt::Insn {
                    mnemonic,
                    operands,
                    span,
                }
            }
            _ => return self.unexpected("an instruction"),
        };
        self.end_stmt()?;
        Ok(stmt)
    }

    // ---- expressions ----

    fn expr(&mut self) -> PR<Expr> {
        self.binary(0)
    }

    fn binop(&self) -> Option<(u8, BinOp)> {
        binop_prec(self.kind())
    }

    /// the operator of `-=`, `|=`, `&=`, `^=`, `*=`, `<<=` or `>>=` at the
    /// cursor: the operator, then an `=` right against it
    fn compound_op(&self) -> Option<BinOp> {
        let op = match self.kind() {
            TokKind::Minus => BinOp::Sub,
            TokKind::Pipe => BinOp::BitOr,
            TokKind::Amp => BinOp::BitAnd,
            TokKind::Caret => BinOp::BitXor,
            TokKind::Star => BinOp::Mul,
            TokKind::Shl => BinOp::Shl,
            TokKind::Shr => BinOp::Shr,
            _ => return None,
        };
        let next = self.toks.get(self.pos + 1)?;
        (next.kind == TokKind::Assign && next.span.start.index == self.peek().span.end.index)
            .then_some(op)
    }

    /// `unary (as Type)*`: a cast binds tighter than any binary operator,
    /// looser than a prefix operator and the postfix `.`, `[]` and calls
    fn cast(&mut self) -> PR<Expr> {
        let mut e = self.unary()?;
        while matches!(self.kind(), TokKind::Ident(n) if n == "as") {
            self.bump();
            let ty = self.type_ref()?;
            let span = e.span().through(&ty.span);
            e = Expr::Cast {
                expr: Box::new(e),
                ty,
                span,
            };
        }
        Ok(e)
    }

    fn binary(&mut self, min_prec: u8) -> PR<Expr> {
        let mut lhs = self.cast()?;
        while let Some((prec, op)) = self.binop() {
            if self.compound_op().is_some() {
                break;
            }
            if prec < min_prec {
                break;
            }
            self.bump();
            // a newline after an operator continues the expression
            self.skip_newlines();
            let rhs = self.binary(prec + 1)?;
            let span = lhs.span().through(rhs.span());
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> PR<Expr> {
        if self.is(&TokKind::At) {
            let at = self.bump();
            let name = self.expect_ident("a static's name after `@`")?;
            let span = at.span.through(&name);
            return Ok(Expr::AddrOf { name, span });
        }
        if self.is(&TokKind::Amp) {
            let amp = self.bump();
            let place = self.postfix()?;
            let span = amp.span.through(place.span());
            return Ok(Expr::Ref {
                place: Box::new(place),
                span,
            });
        }
        // `deref` is a reserved prefix operator: `deref p`, `deref (p as ptr u32)`
        if matches!(self.kind(), TokKind::Ident(n) if n == "deref") {
            let kw = self.bump();
            let operand = self.unary()?;
            let span = kw.span.through(operand.span());
            return Ok(Expr::Unary {
                op: UnOp::Deref,
                operand: Box::new(operand),
                span,
            });
        }
        if self.is(&TokKind::Star) {
            let span = self.peek().span.clone();
            self.error_note(
                &span,
                "`*` is not a prefix operator",
                "dereference a pointer with `deref ptr`",
            );
            return Err(Abort);
        }
        let op = match self.kind() {
            TokKind::Minus => UnOp::Neg,
            TokKind::Bang => UnOp::Not,
            TokKind::Tilde => UnOp::BitNot,
            _ => return self.postfix(),
        };
        let tok = self.bump();
        let operand = self.unary()?;
        let span = tok.span.through(operand.span());
        Ok(Expr::Unary {
            op,
            operand: Box::new(operand),
            span,
        })
    }

    fn postfix(&mut self) -> PR<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.kind() {
                // `a..b` is a range (match pattern), not a field access
                TokKind::Dot if self.at_dotdot() => return Ok(e),
                TokKind::Dot => {
                    self.bump();
                    // `.$size`: a compile-time property, kept with its `$`
                    let name = match self.kind().clone() {
                        TokKind::Reg(n) if !n.is_empty() => {
                            let span = self.bump().span;
                            Ident {
                                name: format!("${n}"),
                                span,
                            }
                        }
                        _ => self.expect_ident("a field name or a `$property`")?,
                    };
                    let span = e.span().through(&name);
                    e = Expr::Field {
                        base: Box::new(e),
                        name,
                        span,
                    };
                }
                TokKind::LBracket => {
                    self.bump();
                    self.enter_nest();
                    let index = self.expr();
                    self.leave_nest();
                    let index = index?;
                    let close = self.expect(&TokKind::RBracket)?;
                    let span = e.span().through(&close);
                    e = Expr::Index {
                        base: Box::new(e),
                        index: Box::new(index),
                        span,
                    };
                }
                TokKind::LParen => {
                    let (args, close) = self.call_args()?;
                    let span = e.span().through(&close);
                    e = Expr::Call {
                        callee: Box::new(e),
                        args,
                        span,
                    };
                }
                _ => return Ok(e),
            }
        }
    }

    fn primary(&mut self) -> PR<Expr> {
        match self.kind().clone() {
            TokKind::Int(value) => Ok(Expr::Int {
                value,
                span: self.bump().span,
            }),
            TokKind::Str(value) => Ok(Expr::Str {
                value,
                span: self.bump().span,
            }),
            TokKind::Asm => {
                let kw = self.bump();
                // newlines are significant inside the block again
                let outer = std::mem::replace(&mut self.nest, 0);
                let block = self.asm_block();
                self.nest = outer;
                let block = block?;
                self.skip_nested_newlines();
                let span = kw.span.through(&block.span);
                Ok(Expr::Asm { block, span })
            }
            TokKind::Const
                if self
                    .toks
                    .get(self.pos + 1)
                    .is_some_and(|t| t.kind == TokKind::LBrace) =>
            {
                let kw = self.bump();
                let open = self.bump();
                self.enter_nest();
                let inner = self.const_body(&open.span);
                self.leave_nest();
                let inner = inner?;
                let close = self.expect(&TokKind::RBrace)?;
                Ok(Expr::ConstBlock {
                    expr: Box::new(inner),
                    span: kw.span.through(&close),
                })
            }
            TokKind::Reg(name) => Ok(Expr::Register {
                name,
                span: self.bump().span,
            }),
            TokKind::Ident(_) if self.peek_is_bang() => Ok(Expr::Macro(self.macro_call(false)?)),
            TokKind::Ident(name) if RESERVED.contains(&name.as_str()) => {
                self.reserved_error(&name);
                Err(Abort)
            }
            TokKind::Ident(name) => Ok(Expr::Name(Ident {
                name,
                span: self.bump().span,
            })),
            TokKind::LParen => {
                self.bump();
                self.enter_nest();
                let inner = self.expr();
                self.leave_nest();
                let inner = inner?;
                self.expect(&TokKind::RParen)?;
                Ok(inner)
            }
            TokKind::LBracket => {
                let open = self.bump();
                self.enter_nest();
                let inner = self.expr();
                self.leave_nest();
                let inner = inner?;
                let close = self.expect(&TokKind::RBracket)?;
                Ok(Expr::Mem {
                    inner: Box::new(inner),
                    span: open.span.through(&close),
                })
            }
            TokKind::LBrace => {
                let open = self.bump();
                self.enter_nest();
                let body = self.literal_body();
                self.leave_nest();
                let (ty, fields) = body?;
                let close = self.expect(&TokKind::RBrace)?;
                Ok(Expr::Literal {
                    ty,
                    fields,
                    span: open.span.through(&close),
                })
            }
            _ => self.unexpected("an expression"),
        }
    }

    /// the single expression of a `const { }`, up to, not including, the `}`
    fn const_body(&mut self, open: &Span) -> PR<Expr> {
        if self.is(&TokKind::RBrace) {
            let close = self.bump();
            let span = open.through(&close.span);
            self.error(&span, "`const { }` needs an expression");
            return Err(Abort);
        }
        let e = self.expr()?;
        if !self.is(&TokKind::RBrace) {
            let t = self.peek().clone();
            self.error_note(
                &t.span,
                format!("expected `}}`, found {}", t.kind),
                "a `const { }` block holds exactly one expression",
            );
            return Err(Abort);
        }
        Ok(e)
    }

    /// `: Type (.field = value),*` up to, not including, the closing `}`;
    /// fields are separated by commas or newlines, a trailing comma is fine
    fn literal_body(&mut self) -> PR<(Ident, Vec<FieldInit>)> {
        if self.eat(&TokKind::Colon).is_none() {
            return self.unexpected("`:` and a type name, as in `{: Type .field = value}`");
        }
        let ty = self.expect_ident("a type name")?;
        // a comma after the type is optional, like between fields
        let mut fields = Vec::new();
        loop {
            while self.eat(&TokKind::Comma).is_some() {}
            if self.is(&TokKind::RBrace) {
                return Ok((ty, fields));
            }
            let dot = self.expect(&TokKind::Dot)?;
            let name = self.expect_ident("a field name")?;
            self.expect(&TokKind::Assign)?;
            let value = self.expr()?;
            let span = dot.span.through(value.span());
            fields.push(FieldInit { name, value, span });
            if !self.is(&TokKind::Comma) && !self.is(&TokKind::RBrace) {
                return self.unexpected("`,` or `}`");
            }
        }
    }
}

/// The binary operator a token starts and its precedence (higher binds
/// tighter): `||` 1, `&&` 2, `==`/`!=` 3, comparisons 4, `|` 5, `^` 6, `&` 7,
/// shifts 8, `+`/`-` 9, `*`/`/`/`%` 10. All are left-associative; a cast
/// (`as`) binds tighter than any of them.
pub fn binop_prec(k: &TokKind) -> Option<(u8, BinOp)> {
    use BinOp::*;
    Some(match k {
        TokKind::OrOr => (1, Or),
        TokKind::AndAnd => (2, And),
        TokKind::EqEq => (3, Eq),
        TokKind::Ne => (3, Ne),
        TokKind::Lt => (4, Lt),
        TokKind::Le => (4, Le),
        TokKind::Gt => (4, Gt),
        TokKind::Ge => (4, Ge),
        TokKind::Pipe => (5, BitOr),
        TokKind::Caret => (6, BitXor),
        TokKind::Amp => (7, BitAnd),
        TokKind::Shl => (8, Shl),
        TokKind::Shr => (8, Shr),
        TokKind::Plus => (9, Add),
        TokKind::Minus => (9, Sub),
        TokKind::Star => (10, Mul),
        TokKind::Slash => (10, Div),
        TokKind::Percent => (10, Rem),
        _ => return None,
    })
}
