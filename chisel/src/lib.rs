//! Rust port of notch's `chisel`: tokenizer, token stream, diagnostics and an
//! extensible parser toolkit built around the [`Parser`] trait.

mod basic_parser;
mod diagnostic;
mod error;
mod location;
mod parser;
mod source;
mod span;
pub mod text;
mod token;
mod token_stream;
mod token_type;
mod tokenizer;
pub mod types;

pub use basic_parser::BasicParser;
pub use diagnostic::{Diagnostic, DiagnosticCode};
pub use error::{PResult, ParseError, ParseErrors, TokenizeError};
pub use location::Location;
pub use parser::{IgnoreGuard, Parser};
pub use source::Source;
pub use span::{Span, Spanned};
pub use token::{Token, TokenKind, TokenValue};
pub use token_stream::{Checkpoint, Lookahead, TokenStream};
pub use token_type::{TokenData, TokenType};
pub use tokenizer::Tokenizer;
