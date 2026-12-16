use crate::{TokenData, TokenType, TokenizeError, Tokenizer};

/// `# ...` to end of line (the newline is consumed, not part of the value).
#[derive(Clone, Copy, Debug, Default)]
pub struct PoundCommentTokenType;

pub const POUND_COMMENT: PoundCommentTokenType = PoundCommentTokenType;

impl TokenType for PoundCommentTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        if !t.take_char('#') {
            return Ok(None);
        }
        let content = t.seek_char('\n');
        Ok(Some(TokenData::str(&content)))
    }
}
