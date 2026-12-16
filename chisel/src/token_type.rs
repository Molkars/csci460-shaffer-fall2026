use crate::{TokenKind, TokenValue, TokenizeError, Tokenizer};

/// Result of a successful match. `token_type` overrides the registered name.
#[derive(Clone, Debug, Default)]
pub struct TokenData {
    pub token_type: Option<TokenKind>,
    pub value: TokenValue,
}

impl TokenData {
    pub fn new(value: TokenValue) -> Self {
        Self {
            token_type: None,
            value,
        }
    }
    pub fn str(s: &str) -> Self {
        Self::new(TokenValue::str(s))
    }
    pub fn empty() -> Self {
        Self::default()
    }
}

/// A matcher. Return `Ok(None)` for "no match"; the tokenizer restores the
/// location itself. On a match, advance the tokenizer and return the data.
pub trait TokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError>;
}

impl<F> TokenType for F
where
    F: Fn(&mut Tokenizer) -> Result<Option<TokenData>, TokenizeError>,
{
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        self(t)
    }
}
