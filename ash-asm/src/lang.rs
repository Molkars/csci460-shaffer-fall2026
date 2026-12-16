//! The oak language: lexer, syntax tree and parser.
//!
//! ```text
//! file  = SOF decl* EOF
//! decl  = name "fn" ["nude"] block
//!       | name "const" [type] "=" expr
//!       | name "asm" ["(" params ")"] asm-block
//! ```
//!
//! Parsing never stops at the first error; see [`parse_file`].

mod ast;
mod lexer;
mod parser;

#[cfg(test)]
mod tests;

pub use ast::*;
pub use lexer::{Tok, TokKind, lex};
pub use parser::{Parsed, RESERVED, binop_prec, parse_file, parse_toks};
