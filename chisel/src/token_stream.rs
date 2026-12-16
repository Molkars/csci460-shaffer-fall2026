use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use crate::{Location, Source, Token};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint(pub usize);

/// Cursor over a token list. Cheap to clone.
#[derive(Clone, Debug)]
pub struct TokenStream {
    source: Rc<Source>,
    tokens: Rc<[Token]>,
    pub index: usize,
}

impl TokenStream {
    pub fn new(source: Rc<Source>, tokens: Vec<Token>) -> Self {
        Self {
            source,
            tokens: tokens.into(),
            index: 0,
        }
    }

    pub fn source(&self) -> &Rc<Source> {
        &self.source
    }
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }
    pub fn size(&self) -> usize {
        self.tokens.len()
    }
    pub fn content(&self) -> String {
        self.source.content()
    }
    pub fn reset(&mut self) {
        self.index = 0;
    }
    pub fn at_end(&self) -> bool {
        self.index >= self.tokens.len()
    }

    /// Token at an absolute index, or `None` out of range.
    pub fn get(&self, i: usize) -> Option<&Token> {
        self.tokens.get(i)
    }

    pub fn peek(&self) -> Token {
        self.tokens
            .get(self.index)
            .cloned()
            .unwrap_or_else(|| self.source.eoi())
    }

    pub fn prev(&self) -> Token {
        match self.index.checked_sub(1) {
            None => self.source.soi(),
            Some(i) => self
                .tokens
                .get(i)
                .or(self.tokens.last())
                .cloned()
                .unwrap_or_else(|| self.source.soi()),
        }
    }

    pub fn take(&mut self) -> Token {
        match self.tokens.get(self.index) {
            Some(t) => {
                let t = t.clone();
                self.index += 1;
                t
            }
            None => self.source.eoi(),
        }
    }

    pub fn matches(t: &Token, types: &[&str]) -> bool {
        types.iter().any(|ty| t.kind == *ty)
    }

    pub fn peek_any(&self, types: &[&str]) -> bool {
        self.tokens
            .get(self.index)
            .is_some_and(|t| Self::matches(t, types))
    }

    pub fn take_any(&mut self, types: &[&str]) -> bool {
        self.consume(types).is_some()
    }

    pub fn consume(&mut self, types: &[&str]) -> Option<Token> {
        if self.peek_any(types) {
            Some(self.take())
        } else {
            None
        }
    }

    pub fn location(&self) -> Location {
        self.peek().span.start
    }

    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint(self.index)
    }
    pub fn restore(&mut self, cp: Checkpoint) {
        self.index = cp.0;
    }

    /// Scope guard that restores the position on drop (unless `commit`ted).
    pub fn lookahead(&mut self) -> Lookahead<'_> {
        Lookahead {
            saved: Some(self.index),
            stream: self,
        }
    }
}

pub struct Lookahead<'a> {
    saved: Option<usize>,
    stream: &'a mut TokenStream,
}

impl Lookahead<'_> {
    /// Keep the current position instead of rewinding.
    pub fn commit(mut self) {
        self.saved = None;
    }
}
impl Deref for Lookahead<'_> {
    type Target = TokenStream;
    fn deref(&self) -> &TokenStream {
        self.stream
    }
}
impl DerefMut for Lookahead<'_> {
    fn deref_mut(&mut self) -> &mut TokenStream {
        self.stream
    }
}
impl Drop for Lookahead<'_> {
    fn drop(&mut self) {
        if let Some(i) = self.saved {
            self.stream.index = i;
        }
    }
}
