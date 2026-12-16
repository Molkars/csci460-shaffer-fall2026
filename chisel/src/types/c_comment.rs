use crate::{Diagnostic, Span, TokenData, TokenType, TokenizeError, Tokenizer};

/// `// ...` line comments and `/* ... */` block comments.
#[derive(Clone, Copy, Debug, Default)]
pub struct CCommentTokenType;

pub const C_COMMENT: CCommentTokenType = CCommentTokenType;

impl TokenType for CCommentTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        if t.take_str("//") {
            let content = t.seek_char('\n');
            return Ok(Some(TokenData::str(&content)));
        }

        let start = t.location();
        if t.take_str("/*") {
            let open_span = Span::new(t.source().clone(), start, t.location());
            return match t.try_seek_str("*/") {
                Some(content) => Ok(Some(TokenData::str(&content))),
                None => Err(Diagnostic::new()
                    .highlight(&open_span)
                    .note("unclosed comment, expected a corresponding */")
                    .into()),
            };
        }

        Ok(None)
    }
}
