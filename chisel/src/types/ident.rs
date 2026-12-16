use crate::{TokenData, TokenType, TokenizeError, Tokenizer};

/// Identifiers: a letter, `_` or `$`, followed by letters, digits, `_` or `$`.
#[derive(Clone, Copy, Debug, Default)]
pub struct IdentTokenType;

pub const IDENT: IdentTokenType = IdentTokenType;

fn is_start_char(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl TokenType for IdentTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        if !t.peek().is_some_and(is_start_char) {
            return Ok(None);
        }
        let mut content = String::new();
        while let Some(c) = t.take() {
            content.push(c);
            if !t.peek().is_some_and(is_char) {
                break;
            }
        }
        Ok(Some(TokenData::str(&content)))
    }
}
