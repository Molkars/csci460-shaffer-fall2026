use crate::{Diagnostic, Span, TokenData, TokenType, TokenValue, TokenizeError, Tokenizer};

/// Integers: decimal, `0x` hex, `0b` binary, `0o` octal; fits in `i32`.
#[derive(Clone, Copy, Debug, Default)]
pub struct IntegerTokenType;

pub const INT: IntegerTokenType = IntegerTokenType;

impl IntegerTokenType {
    /// Is `c` a valid digit in `radix` (2, 8, 10 or 16)? Panics on other radices.
    pub fn is_digit(c: char, radix: u32) -> bool {
        match radix {
            10 => c.is_ascii_digit(),
            8 => ('0'..='7').contains(&c),
            2 => c == '0' || c == '1',
            16 => c.is_ascii_hexdigit(),
            _ => panic!("unsupported radix {radix}"),
        }
    }
}

impl TokenType for IntegerTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        if !t.peek().is_some_and(char::is_numeric) {
            return Ok(None);
        }
        let start = t.location();
        let c = t.take().unwrap();

        let mut base = 10;
        let mut content = String::new();
        if c == '0' {
            if t.take_char('x') {
                base = 16;
            } else if t.take_char('b') {
                base = 2;
            } else if t.take_char('o') {
                base = 8;
            } else {
                content.push('0');
            }
        } else {
            content.push(c);
        }

        while let Some(d) = t.peek() {
            if !Self::is_digit(d, base) {
                break;
            }
            t.take();
            content.push(d);
        }

        match i32::from_str_radix(&content, base) {
            Ok(v) => Ok(Some(TokenData::new(TokenValue::Int(v)))),
            Err(_) => Err(Diagnostic::new()
                .note(format!(
                    "number too large: {content} exceeds the maximum integer value"
                ))
                .highlight(&Span::new(t.source().clone(), start, t.location()))
                .into()),
        }
    }
}
