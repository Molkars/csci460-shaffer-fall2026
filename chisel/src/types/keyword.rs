use std::collections::HashSet;

use crate::{TokenData, TokenType, TokenValue, TokenizeError, Tokenizer};

/// Matches whatever `ident` matches, but only if the text is one of `keywords`.
#[derive(Clone, Debug)]
pub struct KeywordTokenType<T> {
    pub ident_type: T,
    pub keywords: HashSet<String>,
}

impl<T> KeywordTokenType<T> {
    pub fn new(ident_type: T, keywords: HashSet<String>) -> Self {
        Self {
            ident_type,
            keywords,
        }
    }
}

impl<T: TokenType> TokenType for KeywordTokenType<T> {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        let Some(ident) = self.ident_type.tokenize(t)? else {
            return Ok(None);
        };
        let s = ident.value.to_string();
        if !matches!(ident.value, TokenValue::Str(_)) || !self.keywords.contains(&s) {
            return Ok(None);
        }
        Ok(Some(TokenData::str(&s)))
    }
}
