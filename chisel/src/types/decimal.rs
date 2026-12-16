use crate::types::IntegerTokenType;
use crate::{TokenData, TokenType, TokenValue, TokenizeError, Tokenizer};

/// Floating point literals; register before [`IntegerTokenType`].
///
/// Forms: `1.5`, `.5` (only where a member access couldn't occur), `1e10`,
/// `1.5e-3`, `1.5f`/`3F` (f32) and `1.5d`/`3D` (f64; the default). Plain and
/// radix-prefixed integers are left to the integer type, and a trailing dot
/// (`1.`) is not a decimal.
#[derive(Clone, Copy, Debug, Default)]
pub struct DecimalTokenType;

pub const DECIMAL: DecimalTokenType = DecimalTokenType;

fn is_digit(c: Option<char>) -> bool {
    c.is_some_and(|c| IntegerTokenType::is_digit(c, 10))
}

fn take_digits(t: &mut Tokenizer, out: &mut String) -> bool {
    let len = out.len();
    while let Some(c) = t.peek() {
        if !IntegerTokenType::is_digit(c, 10) {
            break;
        }
        t.take();
        out.push(c);
    }
    out.len() > len
}

fn is_ident_part(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// `.5` is only a decimal when the dot can't be a member access.
fn can_start_with_dot(t: &Tokenizer) -> bool {
    match t.peek_prev() {
        None => true,
        Some(p) => {
            !(is_ident_part(Some(p)) || matches!(p, ')' | ']' | '}' | '.' | '?' | '"' | '\''))
        }
    }
}

impl TokenType for DecimalTokenType {
    fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
        let mut content = String::new();
        let mut is_decimal = false;

        if t.peek() == Some('.') {
            if !can_start_with_dot(t) {
                return Ok(None);
            }
            t.take();
            content.push_str("0.");
            if !take_digits(t, &mut content) {
                return Ok(None);
            }
            is_decimal = true;
        } else {
            if t.peek_str("0x") || t.peek_str("0b") || t.peek_str("0o") {
                return Ok(None);
            }
            if !take_digits(t, &mut content) {
                return Ok(None);
            }

            let before_dot = t.location();
            if t.take_char('.') {
                content.push('.');
                if is_digit(t.peek()) && take_digits(t, &mut content) {
                    is_decimal = true;
                } else {
                    // `1.foo` -- not a decimal, leave the dot for member access
                    t.set_location(before_dot);
                    content.pop();
                }
            }
        }

        let before_exponent = t.location();
        if t.take_any(&['e', 'E']) {
            let mut exponent = String::from("e");
            if t.peek_any(&['+', '-']) {
                exponent.push(t.take().unwrap());
            }
            if take_digits(t, &mut exponent) {
                content.push_str(&exponent);
                is_decimal = true;
            } else {
                t.set_location(before_exponent);
            }
        }

        let mut is_float = false;
        if t.take_any(&['f', 'F']) {
            is_float = true;
            is_decimal = true;
        } else if t.take_any(&['d', 'D']) {
            is_decimal = true;
        }

        if !is_decimal || is_ident_part(t.peek()) {
            return Ok(None);
        }

        let value = if is_float {
            TokenValue::Float(content.parse().expect("valid float literal"))
        } else {
            TokenValue::Double(content.parse().expect("valid double literal"))
        };
        Ok(Some(TokenData::new(value)))
    }
}
