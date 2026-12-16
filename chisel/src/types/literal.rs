use std::fmt;
use std::rc::Rc;

use crate::text::repr_str;
use crate::{TokenData, TokenKind, TokenType, TokenizeError, Tokenizer};

/// Matches an exact string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiteralTokenType {
    lex: String,
}

impl LiteralTokenType {
    pub fn new(lex: impl Into<String>) -> Self {
        Self { lex: lex.into() }
    }

    pub fn lex(&self) -> &str {
        &self.lex
    }

    /// Common punctuation/operators, each registered under its own text. The
    /// order matters: longer operators come before their prefixes.
    pub fn common() -> Vec<(TokenKind, Rc<dyn TokenType>)> {
        const COMMON: &[&str] = &[
            "~", "}", "||", "|=", "|", "{", "^=", "^", "]", "\\", "[", "?[", "??", "?:", "?",
            ">>>", ">>=", ">>", ">=", ">", "==", "=", "<=", "<<=", "<<", "<", ";", ":", "/=", "/",
            ".", "->", "-=", "-", ",", "+=", "+", "*=", "*", ")", "(", "&=", "&&", "&", "%=", "%",
            "#", "!=", "!",
        ];
        COMMON
            .iter()
            .map(|s| {
                (
                    TokenKind::new(s),
                    Rc::new(LiteralTokenType::new(*s)) as Rc<dyn TokenType>,
                )
            })
            .collect()
    }
}

impl TokenType for LiteralTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        if !t.take_str(&self.lex) {
            return Ok(None);
        }
        Ok(Some(TokenData::str(&self.lex)))
    }
}

impl fmt::Display for LiteralTokenType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Literal({})", repr_str(&self.lex))
    }
}
