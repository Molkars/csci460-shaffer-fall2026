use std::rc::Rc;

use crate::text::repr_char;
use crate::{
    Diagnostic, Location, Source, Span, Token, TokenKind, TokenStream, TokenType, TokenizeError,
};

type Res<T> = Result<T, TokenizeError>;

/// Registry of token types (a "template", `source == None`) or an active
/// tokenizer over a source created from one.
#[derive(Clone)]
pub struct Tokenizer {
    source: Option<Rc<Source>>,
    loc: Location,
    token_types: Vec<(TokenKind, Rc<dyn TokenType>)>,
    peeked: Option<Token>,
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Tokenizer {
    pub fn new() -> Self {
        Self {
            source: None,
            loc: Location::default(),
            token_types: Vec::new(),
            peeked: None,
        }
    }

    // ---- builder ----

    pub fn with_token_type(mut self, name: &str, t: impl TokenType + 'static) -> Self {
        self.token_types.push((TokenKind::new(name), Rc::new(t)));
        self
    }

    pub fn with_token_types<T: TokenType + 'static>(
        mut self,
        name: &str,
        ts: impl IntoIterator<Item = T>,
    ) -> Self {
        for t in ts {
            self.token_types.push((TokenKind::new(name), Rc::new(t)));
        }
        self
    }

    /// Register `(name, type)` pairs, e.g. `LiteralTokenType::common()`.
    pub fn with_pairs(mut self, pairs: Vec<(TokenKind, Rc<dyn TokenType>)>) -> Self {
        self.token_types.extend(pairs);
        self
    }

    pub fn create(&self, source: Rc<Source>) -> Self {
        self.create_at(source, Location::default())
    }

    pub fn create_at(&self, source: Rc<Source>, start: Location) -> Self {
        Self {
            source: Some(source),
            loc: start,
            token_types: self.token_types.clone(),
            peeked: None,
        }
    }

    // ---- tokens ----

    fn scan(&mut self) -> Res<Option<Token>> {
        let start = self.loc;
        let types = self.token_types.clone();
        for (name, tt) in types {
            self.loc = start;
            if let Some(data) = tt.tokenize(self)? {
                let kind = data.token_type.unwrap_or(name);
                let span = Span::new(self.source().clone(), start, self.loc);
                return Ok(Some(Token::with_value(span, kind, data.value)));
            }
        }
        self.loc = start;
        Ok(None)
    }

    pub fn next_token(&mut self) -> Res<Option<Token>> {
        if let Some(t) = self.peeked.take() {
            self.loc = t.span.end;
            return Ok(Some(t));
        }
        self.scan()
    }

    pub fn peek_token(&mut self) -> Res<Option<Token>> {
        if let Some(t) = &self.peeked {
            return Ok(Some(t.clone()));
        }
        let start = self.loc;
        let t = self.scan()?;
        self.loc = start;
        self.peeked = t.clone();
        Ok(t)
    }

    pub fn tokenize(&mut self, terminals: &[&str]) -> Res<TokenStream> {
        let Some(source) = self.source.clone() else {
            return Err(Diagnostic::new()
                .note("cannot tokenize with a template tokenizer (no source)")
                .into());
        };
        let mut out = Vec::new();
        while self.loc.index < source.len() {
            let before = self.loc.index;
            match self.tokenize_one(terminals)? {
                None => break,
                Some(t) => {
                    if self.loc.index == before {
                        return Err(Diagnostic::new()
                            .title("infinite loop")
                            .highlight(&t)
                            .note("infinite loop: token type matched without consuming input")
                            .note(format!("token type {} with value {}", t.kind, t.value))
                            .into());
                    }
                    out.push(t);
                }
            }
        }
        Ok(TokenStream::new(source, out))
    }

    pub fn tokenize_source(&self, source: Rc<Source>, terminals: &[&str]) -> Res<TokenStream> {
        self.create(source).tokenize(terminals)
    }

    /// `Ok(None)` means a terminal token was reached (left unconsumed).
    pub fn tokenize_one(&mut self, terminals: &[&str]) -> Res<Option<Token>> {
        let Some(peeked) = self.peek_token()? else {
            let c = self.peek().unwrap_or('\0');
            return Err(Diagnostic::new()
                .highlight(&self.current_char_span())
                .note(format!("unexpected character {}", repr_char(c)))
                .into());
        };
        if terminals.iter().any(|t| peeked.kind == *t) {
            return Ok(None);
        }
        self.next_token()
    }

    // ---- character level ----

    pub fn source(&self) -> &Rc<Source> {
        self.source
            .as_ref()
            .expect("template tokenizer has no source")
    }
    pub fn location(&self) -> Location {
        self.loc
    }
    pub fn set_location(&mut self, l: Location) {
        self.loc = l;
    }
    pub fn at_end(&self) -> bool {
        self.loc.index >= self.source().len()
    }
    pub fn peek(&self) -> Option<char> {
        self.source().char_at(self.loc.index)
    }
    pub fn peek_is(&self, c: char) -> bool {
        self.peek() == Some(c)
    }
    pub fn peek_any(&self, cs: &[char]) -> bool {
        self.peek().is_some_and(|c| cs.contains(&c))
    }
    /// Char `n` ahead of the cursor (0 = `peek`).
    pub fn peek_at(&self, n: usize) -> Option<char> {
        self.source().char_at(self.loc.index + n)
    }
    /// Char before the cursor.
    pub fn peek_prev(&self) -> Option<char> {
        self.loc
            .index
            .checked_sub(1)
            .and_then(|i| self.source().char_at(i))
    }
    pub fn peek_str(&self, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(i, c)| self.peek_at(i) == Some(c))
    }

    pub fn take(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.loc = self.loc.next(c);
        Some(c)
    }
    pub fn take_char(&mut self, c: char) -> bool {
        self.take_if(|x| x == c)
    }
    pub fn take_any(&mut self, cs: &[char]) -> bool {
        self.take_if(|x| cs.contains(&x))
    }
    pub fn take_if(&mut self, f: impl Fn(char) -> bool) -> bool {
        if self.peek().is_some_and(f) {
            self.take();
            true
        } else {
            false
        }
    }
    pub fn take_n(&mut self, n: usize) -> String {
        let mut s = String::new();
        for _ in 0..n {
            match self.take() {
                Some(c) => s.push(c),
                None => break,
            }
        }
        s
    }
    /// Consume the whole prefix atomically, or nothing.
    pub fn take_str(&mut self, s: &str) -> bool {
        if self.peek_str(s) {
            for _ in s.chars() {
                self.take();
            }
            true
        } else {
            false
        }
    }

    /// Consume through `end` (inclusive); returns the text before it. At EOF
    /// returns what was collected.
    pub fn seek_char(&mut self, end: char) -> String {
        let mut s = String::new();
        while let Some(c) = self.take() {
            if c == end {
                break;
            }
            s.push(c);
        }
        s
    }
    pub fn seek_str(&mut self, end: &str) -> String {
        self.seek_str_inner(end).0
    }
    /// Like `seek_str` but `None` if `end` never appears; the cursor is then
    /// left at EOF (callers do not rewind).
    pub fn try_seek_str(&mut self, end: &str) -> Option<String> {
        match self.seek_str_inner(end) {
            (s, true) => Some(s),
            _ => None,
        }
    }
    fn seek_str_inner(&mut self, end: &str) -> (String, bool) {
        let mut s = String::new();
        loop {
            if self.take_str(end) {
                return (s, true);
            }
            match self.take() {
                Some(c) => s.push(c),
                None => return (s, false),
            }
        }
    }

    pub fn lex(&self, start: Location, end: Location) -> String {
        self.source().slice(start.index, end.index)
    }
    pub fn current_char_span(&self) -> Span {
        Span::new(self.source().clone(), self.loc, self.loc)
    }
}

impl std::fmt::Display for Tokenizer {
    /// Source content with `*` marking the cursor.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.source {
            None => f.write_str("<template tokenizer>"),
            Some(s) => write!(
                f,
                "{}*{}",
                s.slice(0, self.loc.index),
                s.slice(self.loc.index, s.len())
            ),
        }
    }
}
