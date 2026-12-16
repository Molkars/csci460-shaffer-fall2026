//! Hand-written lexer. Unlike chisel's tokenizer it never aborts: problems
//! are pushed onto the diagnostics vector and lexing continues. Newlines are
//! tokens because statements are line-delimited.

use std::fmt;
use std::rc::Rc;

use chisel::{Diagnostic, Location, Source, Span, Spanned};

#[derive(Clone, Debug, PartialEq)]
pub enum TokKind {
    Ident(String),
    /// `$pc`, `$d0`; a bare `$` has an empty name
    Reg(String),
    Int(u64),
    Str(String),

    Fn,
    Const,
    Asm,
    If,
    Else,
    Static,
    Union,
    Struct,

    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Dot,
    Newline,

    Assign,
    /// `+=`
    PlusAssign,
    /// `=>`, between a `match` pattern and its arm
    FatArrow,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Shl,
    Shr,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Tilde,
    At,
    Bang,
    AndAnd,
    OrOr,

    Eof,
}

impl fmt::Display for TokKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use TokKind::*;
        let s = match self {
            Ident(n) => return write!(f, "identifier `{n}`"),
            Reg(n) => return write!(f, "register `${n}`"),
            Int(_) => "integer",
            Str(_) => "string",
            Fn => "`fn`",
            Const => "`const`",
            Asm => "`asm`",
            If => "`if`",
            Else => "`else`",
            Static => "`static`",
            Union => "`union`",
            Struct => "`struct`",
            At => "`@`",
            LBrace => "`{`",
            RBrace => "`}`",
            LParen => "`(`",
            RParen => "`)`",
            LBracket => "`[`",
            RBracket => "`]`",
            Comma => "`,`",
            Colon => "`:`",
            Semi => "`;`",
            Dot => "`.`",
            Newline => "newline",
            Assign => "`=`",
            PlusAssign => "`+=`",
            FatArrow => "`=>`",
            EqEq => "`==`",
            Ne => "`!=`",
            Lt => "`<`",
            Le => "`<=`",
            Gt => "`>`",
            Ge => "`>=`",
            Shl => "`<<`",
            Shr => "`>>`",
            Plus => "`+`",
            Minus => "`-`",
            Star => "`*`",
            Slash => "`/`",
            Percent => "`%`",
            Amp => "`&`",
            Pipe => "`|`",
            Caret => "`^`",
            Tilde => "`~`",
            Bang => "`!`",
            AndAnd => "`&&`",
            OrOr => "`||`",
            Eof => "end of file",
        };
        f.write_str(s)
    }
}

#[derive(Clone, Debug)]
pub struct Tok {
    pub kind: TokKind,
    pub span: Span,
}

impl Spanned for Tok {
    fn span(&self) -> &Span {
        &self.span
    }
}

/// Tokenize the whole source. The result always ends with [`TokKind::Eof`].
pub fn lex(source: &Rc<Source>, diags: &mut Vec<Diagnostic>) -> Vec<Tok> {
    let mut lx = Lexer {
        src: source.clone(),
        loc: Location::default(),
        out: Vec::new(),
        diags,
    };
    lx.run();
    let eof = Span::at(source.clone(), source.end_of_input());
    lx.out.push(Tok {
        kind: TokKind::Eof,
        span: eof,
    });
    lx.out
}

struct Lexer<'d> {
    src: Rc<Source>,
    loc: Location,
    out: Vec<Tok>,
    diags: &'d mut Vec<Diagnostic>,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.src.char_at(self.loc.index)
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.src.char_at(self.loc.index + n)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.loc = self.loc.next(c);
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn span_from(&self, start: Location) -> Span {
        Span::new(self.src.clone(), start, self.loc)
    }

    fn error(&mut self, span: Span, title: impl Into<String>) {
        self.diags
            .push(Diagnostic::new().title(title).highlight(&span));
    }

    fn push(&mut self, kind: TokKind, start: Location) {
        let span = self.span_from(start);
        self.out.push(Tok { kind, span });
    }

    fn run(&mut self) {
        while let Some(c) = self.peek() {
            let start = self.loc;
            match c {
                ' ' | '\t' | '\r' => {
                    self.bump();
                }
                '\n' => {
                    self.bump();
                    // collapse blank lines, and drop leading ones
                    if self.out.last().is_some_and(|t| t.kind != TokKind::Newline) {
                        self.push(TokKind::Newline, start);
                    }
                }
                '/' if self.peek_at(1) == Some('/') => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.bump();
                    }
                }
                '/' if self.peek_at(1) == Some('*') => self.block_comment(),
                '"' => self.string(),
                '$' => {
                    self.bump();
                    let mut name = String::new();
                    while let Some(c) = self.peek().filter(|&c| is_ident_char(c)) {
                        name.push(c);
                        self.bump();
                    }
                    self.push(TokKind::Reg(name), start);
                }
                c if c.is_ascii_digit() => self.number(),
                c if is_ident_start(c) => {
                    let mut name = String::new();
                    while let Some(c) = self.peek().filter(|&c| is_ident_char(c)) {
                        name.push(c);
                        self.bump();
                    }
                    let kind = match name.as_str() {
                        "fn" => TokKind::Fn,
                        "const" => TokKind::Const,
                        "asm" => TokKind::Asm,
                        "if" => TokKind::If,
                        "else" => TokKind::Else,
                        "static" => TokKind::Static,
                        "union" => TokKind::Union,
                        "struct" => TokKind::Struct,
                        _ => TokKind::Ident(name),
                    };
                    self.push(kind, start);
                }
                _ => self.punct(),
            }
        }
    }

    fn block_comment(&mut self) {
        let start = self.loc;
        self.bump();
        self.bump();
        loop {
            match self.bump() {
                Some('*') if self.eat('/') => return,
                Some(_) => {}
                None => {
                    let open = Span::new(self.src.clone(), start, start.next('/').next('*'));
                    self.error(open, "unclosed block comment, expected a closing `*/`");
                    return;
                }
            }
        }
    }

    fn punct(&mut self) {
        use TokKind::*;
        let start = self.loc;
        let c = self.bump().unwrap();
        let kind = match c {
            '{' => LBrace,
            '}' => RBrace,
            '(' => LParen,
            ')' => RParen,
            '[' => LBracket,
            ']' => RBracket,
            ',' => Comma,
            ':' => Colon,
            ';' => Semi,
            '.' => Dot,
            '+' if self.eat('=') => PlusAssign,
            '+' => Plus,
            '-' => Minus,
            '*' => Star,
            '/' => Slash,
            '%' => Percent,
            '@' => At,
            '^' => Caret,
            '~' => Tilde,
            '=' if self.eat('=') => EqEq,
            '=' if self.eat('>') => FatArrow,
            '=' => Assign,
            '!' if self.eat('=') => Ne,
            '!' => Bang,
            '<' if self.eat('=') => Le,
            '<' if self.eat('<') => Shl,
            '<' => Lt,
            '>' if self.eat('=') => Ge,
            '>' if self.eat('>') => Shr,
            '>' => Gt,
            '&' if self.eat('&') => AndAnd,
            '&' => Amp,
            '|' if self.eat('|') => OrOr,
            '|' => Pipe,
            other => {
                let span = self.span_from(start);
                self.error(span, format!("unexpected character {other:?}"));
                return;
            }
        };
        self.push(kind, start);
    }

    fn number(&mut self) {
        let start = self.loc;
        let mut text = String::new();
        // swallow the whole word so `12abc` is one error, not two tokens
        while let Some(c) = self.peek().filter(|&c| is_ident_char(c)) {
            text.push(c);
            self.bump();
        }
        let (radix, digits) = match text.get(..2) {
            Some("0x") => (16, &text[2..]),
            Some("0b") => (2, &text[2..]),
            Some("0o") => (8, &text[2..]),
            _ => (10, &text[..]),
        };
        let clean: String = digits.chars().filter(|&c| c != '_').collect();
        let value = match u64::from_str_radix(&clean, radix) {
            Ok(v) => v,
            Err(e) => {
                let span = self.span_from(start);
                let why = match e.kind() {
                    std::num::IntErrorKind::PosOverflow => "integer literal is too large",
                    std::num::IntErrorKind::Empty => "integer literal has no digits",
                    _ => "invalid digit in integer literal",
                };
                self.error(span, why);
                0
            }
        };
        self.push(TokKind::Int(value), start);
    }

    fn string(&mut self) {
        let start = self.loc;
        self.bump();
        let mut value = String::new();
        loop {
            match self.peek() {
                Some('"') => {
                    self.bump();
                    break;
                }
                None | Some('\n') => {
                    let span = self.span_from(start);
                    self.error(span, "unterminated string, expected a closing `\"`");
                    break;
                }
                Some('\\') => {
                    let esc_start = self.loc;
                    self.bump();
                    match self.peek() {
                        Some(c @ ('\\' | '"')) => {
                            value.push(c);
                            self.bump();
                        }
                        Some('n') => {
                            value.push('\n');
                            self.bump();
                        }
                        Some('r') => {
                            value.push('\r');
                            self.bump();
                        }
                        Some('t') => {
                            value.push('\t');
                            self.bump();
                        }
                        Some('0') => {
                            value.push('\0');
                            self.bump();
                        }
                        Some(c) if c != '\n' => {
                            self.bump();
                            let span = self.span_from(esc_start);
                            self.error(span, format!("invalid escape `\\{c}`"));
                        }
                        _ => {} // unterminated, reported by the next iteration
                    }
                }
                Some(c) => {
                    value.push(c);
                    self.bump();
                }
            }
        }
        self.push(TokKind::Str(value), start);
    }
}
