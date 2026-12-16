use crate::{TokenData, TokenType, TokenizeError, Tokenizer};

/// A run of whitespace characters.
#[derive(Clone, Copy, Debug, Default)]
pub struct WhitespaceTokenType;

pub const WHITESPACE: WhitespaceTokenType = WhitespaceTokenType;

impl TokenType for WhitespaceTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        let mut lex = String::new();
        while let Some(c) = t.peek() {
            if !c.is_whitespace() {
                break;
            }
            t.take();
            lex.push(c);
        }
        if lex.is_empty() {
            return Ok(None);
        }
        Ok(Some(TokenData::str(&lex)))
    }
}
