use crate::text::repr_char;
use crate::{Diagnostic, Span, TokenData, TokenType, TokenizeError, Tokenizer};

/// `"..."` / `'...'` strings with `\\ \n \r \t` and matching-quote escapes.
#[derive(Clone, Copy, Debug, Default)]
pub struct CStringTokenType;

pub const STR: CStringTokenType = CStringTokenType;

impl TokenType for CStringTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        let start = t.location();

        if !t.peek_any(&['"', '\'']) {
            return Ok(None);
        }
        let quote = t.take().unwrap();

        let mut content = String::new();
        while let Some(c) = t.peek() {
            if c == quote || c == '\n' {
                break;
            }

            t.take();
            if c != '\\' {
                content.push(c);
                continue;
            }

            let Some(e) = t.take() else {
                return Err(Diagnostic::new()
                    .highlight(&Span::new(t.source().clone(), start, t.location()))
                    .note("invalid escape, expected something after '\\'")
                    .into());
            };
            match e {
                '\\' => content.push('\\'),
                'n' => content.push('\n'),
                'r' => content.push('\r'),
                't' => content.push('\t'),
                '"' if quote == '"' => content.push('"'),
                '\'' if quote == '\'' => content.push('\''),
                _ => {
                    return Err(Diagnostic::new()
                        .highlight(&Span::at(t.source().clone(), t.location()))
                        .note(format!("invalid escape {}", repr_char(e)))
                        .into());
                }
            }
        }

        if !t.take_char(quote) {
            return Err(Diagnostic::new()
                .highlight(&Span::new(t.source().clone(), t.location(), t.location()))
                .note(format!(
                    "unterminated string, expected the quote character {quote}"
                ))
                .into());
        }

        Ok(Some(TokenData::str(&content)))
    }
}
