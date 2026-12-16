use crate::types::IDENT;
use crate::{TokenData, TokenType, TokenValue, TokenizeError, Tokenizer};

/// `true` / `false`.
#[derive(Clone, Copy, Debug, Default)]
pub struct BooleanTokenType;

pub const BOOL: BooleanTokenType = BooleanTokenType;

impl TokenType for BooleanTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        let Some(ident) = IDENT.tokenize(t)? else {
            return Ok(None);
        };
        match ident.value.to_string().as_str() {
            "true" => Ok(Some(TokenData::new(TokenValue::Bool(true)))),
            "false" => Ok(Some(TokenData::new(TokenValue::Bool(false)))),
            _ => Ok(None),
        }
    }
}
