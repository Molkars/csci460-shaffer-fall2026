//! The concrete parser state. All behaviour lives in the [`Parser`] trait; the
//! helpers here are "raw": they never skip ignored tokens.

use std::collections::HashSet;
use std::rc::Rc;

use crate::{Parser, Source, Token, TokenKind, TokenStream};

/// Plain, cheaply-clonable parser state: a token cursor plus the sets of
/// ignored token kinds and temporary end-token kinds.
#[derive(Clone, Debug)]
pub struct BasicParser {
    pub tokens: TokenStream,
    pub ignored: Rc<HashSet<TokenKind>>,
    pub end_tokens: Rc<HashSet<TokenKind>>,
}

impl BasicParser {
    pub fn new(tokens: TokenStream) -> Self {
        Self {
            tokens,
            ignored: Rc::default(),
            end_tokens: Rc::default(),
        }
    }

    /// Token under the cursor, ignoring nothing and honouring no end tokens.
    pub fn raw_peek(&self) -> Option<&Token> {
        self.tokens.get(self.tokens.index)
    }

    /// Token `n` positions ahead of the cursor (0 = `raw_peek`).
    pub fn raw_peek_at(&self, n: usize) -> Option<&Token> {
        self.tokens.get(self.tokens.index + n)
    }

    /// Move past one token; returns it, or `None` at the physical end.
    pub fn raw_take(&mut self) -> Option<Token> {
        let t = self.raw_peek()?.clone();
        self.tokens.index += 1;
        Some(t)
    }

    /// Skip one token without returning it.
    pub fn advance(&mut self) {
        if !self.tokens.at_end() {
            self.tokens.index += 1;
        }
    }

    /// True if the stream is physically exhausted.
    pub fn raw_at_end(&self) -> bool {
        self.tokens.at_end()
    }

    /// True if physically exhausted or the next raw token is a temporary end token.
    pub fn raw_virtual_end(&self) -> bool {
        match self.raw_peek() {
            None => true,
            Some(t) => self.end_tokens.contains(&t.kind),
        }
    }

    pub fn raw_source(&self) -> &Rc<Source> {
        self.tokens.source()
    }

    pub fn add_ignored(&mut self, kind: &str) -> bool {
        Rc::make_mut(&mut self.ignored).insert(TokenKind::new(kind))
    }

    pub fn remove_ignored(&mut self, kind: &TokenKind) -> bool {
        Rc::make_mut(&mut self.ignored).remove(kind)
    }

    pub fn add_end_token(&mut self, kind: &str) -> bool {
        Rc::make_mut(&mut self.end_tokens).insert(TokenKind::new(kind))
    }

    pub fn remove_end_token(&mut self, kind: &TokenKind) -> bool {
        Rc::make_mut(&mut self.end_tokens).remove(kind)
    }
}

/// An empty parser over an empty source; lets wrappers `#[derive(Default)]`.
impl Default for BasicParser {
    fn default() -> Self {
        Self::new(TokenStream::new(Source::new("", ""), Vec::new()))
    }
}

impl Parser for BasicParser {
    fn core(&self) -> &BasicParser {
        self
    }
    fn core_mut(&mut self) -> &mut BasicParser {
        self
    }
    fn from_core(core: BasicParser) -> Self {
        core
    }
}
