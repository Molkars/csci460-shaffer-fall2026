//! Built-in token types (port of notch `chisel.type`).

mod boolean;
mod c_comment;
mod c_string;
mod decimal;
mod ident;
mod integer;
mod keyword;
mod literal;
mod pound_comment;
mod whitespace;

pub use boolean::{BOOL, BooleanTokenType};
pub use c_comment::{C_COMMENT, CCommentTokenType};
pub use c_string::{CStringTokenType, STR};
pub use decimal::{DECIMAL, DecimalTokenType};
pub use ident::{IDENT, IdentTokenType};
pub use integer::{INT, IntegerTokenType};
pub use keyword::KeywordTokenType;
pub use literal::LiteralTokenType;
pub use pound_comment::{POUND_COMMENT, PoundCommentTokenType};
pub use whitespace::{WHITESPACE, WhitespaceTokenType};
