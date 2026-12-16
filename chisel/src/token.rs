use std::fmt;
use std::rc::Rc;

use crate::Span;

/// Token type name (open-ended: users register their own).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TokenKind(Rc<str>);

impl TokenKind {
    pub fn new(s: &str) -> Self {
        Self(Rc::from(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl From<&str> for TokenKind {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}
impl PartialEq<str> for TokenKind {
    fn eq(&self, o: &str) -> bool {
        &*self.0 == o
    }
}
impl PartialEq<&str> for TokenKind {
    fn eq(&self, o: &&str) -> bool {
        &*self.0 == *o
    }
}
impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum TokenValue {
    #[default]
    None,
    Str(Rc<str>),
    Int(i32),
    Bool(bool),
    Float(f32),
    Double(f64),
}

impl TokenValue {
    pub fn str(s: &str) -> Self {
        Self::Str(Rc::from(s))
    }
}

impl fmt::Display for TokenValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("null"),
            Self::Str(s) => f.write_str(s),
            Self::Int(i) => write!(f, "{i}"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Float(x) => write!(f, "{x}"),
            Self::Double(x) => write!(f, "{x}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub span: Span,
    pub kind: TokenKind,
    pub value: TokenValue,
}

impl Token {
    pub fn new(span: Span, kind: TokenKind) -> Self {
        Self {
            span,
            kind,
            value: TokenValue::None,
        }
    }

    pub fn with_value(span: Span, kind: TokenKind, value: TokenValue) -> Self {
        Self { span, kind, value }
    }

    pub fn with_kind(&self, kind: TokenKind) -> Self {
        Self {
            kind,
            ..self.clone()
        }
    }

    pub fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }

    pub fn str(&self) -> String {
        self.value.to_string()
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self.value {
            TokenValue::Bool(b) => Some(b),
            _ => None,
        }
    }
    pub fn as_int(&self) -> Option<i32> {
        match self.value {
            TokenValue::Int(i) => Some(i),
            _ => None,
        }
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Token(type=\"{}\" at {}@{})",
            self.kind, self.span.source.id, self.span.start.index
        )
    }
}
