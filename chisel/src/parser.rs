//! The [`Parser`] trait: the full parsing API as provided methods over a
//! [`BasicParser`] core, routed through overridable hooks.

use std::collections::HashSet;
use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;

use crate::text::repr_str;
use crate::{
    BasicParser, Checkpoint, Diagnostic, Location, PResult, ParseError, Source, Span, Token,
    TokenKind, TokenStream, TokenizeError, Tokenizer,
};

/// Implement for a type that wraps a [`BasicParser`] (see [`impl_parser!`]).
///
/// `Copy` is impossible (the core holds `Rc`s), but `Clone` is O(1); use
/// [`Parser::fork`] for speculative parsing and [`Parser::checkpoint`] for
/// cheap backtracking.
pub trait Parser: Clone + Sized {
    fn core(&self) -> &BasicParser;
    fn core_mut(&mut self) -> &mut BasicParser;
    fn from_core(core: BasicParser) -> Self;

    // ---- hooks (override to customise; everything below routes through them) ----

    /// Whether `token` is skipped by every lookahead/consume operation.
    fn is_ignored(&self, token: &Token) -> bool {
        self.core().ignored.contains(&token.kind)
    }

    /// Advance past ignored tokens (stops at the end / a temporary end token).
    fn skip_ignored(&mut self) {
        loop {
            if self.core().raw_virtual_end() {
                break;
            }
            let ignored = self.core().raw_peek().is_some_and(|t| self.is_ignored(t));
            if !ignored {
                break;
            }
            self.core_mut().advance();
        }
    }

    /// Whether no (non-ignored) tokens remain, or the next token is a temporary end token.
    fn at_end(&mut self) -> bool {
        self.skip_ignored();
        self.core().raw_virtual_end()
    }

    /// Build the error for a problem at `span`.
    fn error_at(&self, span: &Span, msg: &str) -> ParseError {
        ParseError::new(Diagnostic::new().highlight(span).note(msg))
    }

    // ---- construction ----

    /// A new parser sharing `self`'s extra state but using `core`.
    fn with_core(&self, core: BasicParser) -> Self {
        let mut p = self.clone();
        *p.core_mut() = core;
        p
    }

    /// Independent copy of the current position (O(1)).
    fn fork(&self) -> Self {
        self.clone()
    }

    /// Tokenize `line` with a template `tokenizer`; keeps ignored/end sets and extra state.
    fn parse_line(&self, tokenizer: &Tokenizer, line: &str) -> Result<Self, TokenizeError> {
        let tokens = tokenizer.tokenize_source(Source::new("line", line), &[])?;
        let c = self.core();
        Ok(self.with_core(BasicParser {
            tokens,
            ignored: c.ignored.clone(),
            end_tokens: c.end_tokens.clone(),
        }))
    }

    /// A parser over the tokens in `range` (absolute token indices, clamped).
    fn sub_parser(&self, range: Range<usize>) -> Self {
        let c = self.core();
        let all = c.tokens.tokens();
        let end = range.end.min(all.len());
        let start = range.start.min(end);
        let tokens = TokenStream::new(c.tokens.source().clone(), all[start..end].to_vec());
        self.with_core(BasicParser {
            tokens,
            ignored: c.ignored.clone(),
            end_tokens: c.end_tokens.clone(),
        })
    }

    // ---- inspection ----

    fn source(&self) -> &Rc<Source> {
        self.core().tokens.source()
    }

    fn source_id(&self) -> &str {
        &self.core().tokens.source().id
    }

    /// Most recently consumed non-ignored token, or the start-of-input token.
    fn last_token(&self) -> Token {
        let c = self.core();
        let mut i = c.tokens.index;
        while i > 0 {
            i -= 1;
            if let Some(t) = c.tokens.get(i)
                && !self.is_ignored(t)
            {
                return t.clone();
            }
        }
        c.tokens.source().soi()
    }

    /// The next significant token, or the end-of-input token.
    fn current_token(&mut self) -> Token {
        if self.at_end() {
            return self.core().tokens.source().eoi();
        }
        self.core().tokens.peek()
    }

    /// The next significant token, or `None` at the end.
    fn peek(&mut self) -> Option<Token> {
        if self.at_end() {
            None
        } else {
            Some(self.core().tokens.peek())
        }
    }

    /// The significant token after the current one, or the end-of-input token.
    fn peek_next(&mut self) -> Token {
        self.skip_ignored();
        let c = self.core();
        let mut i = c.tokens.index + 1;
        while let Some(t) = c.tokens.get(i) {
            if !self.is_ignored(t) {
                return t.clone();
            }
            i += 1;
        }
        c.tokens.source().eoi()
    }

    fn peek_type(&mut self, kind: &str) -> bool {
        self.peek_any(&[kind])
    }

    fn peek_any(&mut self, kinds: &[&str]) -> bool {
        if self.at_end() {
            return false;
        }
        TokenStream::matches(&self.core().tokens.peek(), kinds)
    }

    // ---- consuming ----

    fn take(&mut self) -> Option<Token> {
        if self.at_end() {
            return None;
        }
        self.core_mut().raw_take()
    }

    /// Consume the next token if it is of `kind`.
    fn take_type(&mut self, kind: &str) -> bool {
        self.consume(&[kind]).is_some()
    }

    /// Consume and return the next token if it is one of `kinds`.
    fn consume(&mut self, kinds: &[&str]) -> Option<Token> {
        if self.peek_any(kinds) {
            self.core_mut().raw_take()
        } else {
            None
        }
    }

    /// Like [`consume`](Parser::consume) but errors with `msg` and the found token kind.
    fn require(&mut self, kind: &str, msg: &str) -> PResult<Token> {
        if let Some(t) = self.consume(&[kind]) {
            return Ok(t);
        }
        let cur = self.current_token();
        let mut err = self.error_at(&cur.span, msg);
        let d = std::mem::take(&mut err.diagnostic);
        err.diagnostic = d.note(format!("instead found {}", repr_str(cur.kind.as_str())));
        Err(err)
    }

    /// Like [`consume`](Parser::consume) but errors (highlighting the current token) with `msg`.
    fn expect(&mut self, kind: &str, msg: &str) -> PResult<Token> {
        if let Some(t) = self.consume(&[kind]) {
            return Ok(t);
        }
        let cur = self.current_token();
        Err(self.error_at(&cur.span, msg))
    }

    // ---- misc ----

    /// Source text between two locations.
    fn lex(&self, start: Location, end: Location) -> String {
        self.core().tokens.source().slice(start.index, end.index)
    }

    /// Span from the current token through the end of input.
    fn rest_span(&mut self) -> Span {
        let cur = self.current_token();
        cur.span.through(&self.core().tokens.source().eoi())
    }

    fn checkpoint(&self) -> Checkpoint {
        self.core().tokens.checkpoint()
    }

    fn restore(&mut self, cp: Checkpoint) {
        self.core_mut().tokens.restore(cp);
    }

    /// Ignore `kinds` until the guard drops (only kinds not already ignored are removed again).
    fn ignore_types(&mut self, kinds: &[&str]) -> IgnoreGuard<'_, Self> {
        let mut added = Vec::new();
        for k in kinds {
            if self.core_mut().add_ignored(k) {
                added.push(TokenKind::new(k));
            }
        }
        IgnoreGuard {
            parser: self,
            added,
        }
    }

    /// Closure sugar over [`ignore_types`](Parser::ignore_types).
    fn with_ignored<R>(&mut self, kinds: &[&str], f: impl FnOnce(&mut Self) -> R) -> R {
        let mut g = self.ignore_types(kinds);
        f(&mut g)
    }

    /// Run `f` with `kinds` acting as a virtual end of input; the previous end set is restored after.
    fn with_end_tokens<R>(&mut self, kinds: &[&str], f: impl FnOnce(&mut Self) -> R) -> R {
        let saved = self.core().end_tokens.clone();
        let mut set: HashSet<TokenKind> = (*saved).clone();
        set.extend(kinds.iter().map(|k| TokenKind::new(k)));
        self.core_mut().end_tokens = Rc::new(set);
        let r = f(self);
        self.core_mut().end_tokens = saved;
        r
    }
}

/// Scope guard returned by [`Parser::ignore_types`]; derefs to the parser.
pub struct IgnoreGuard<'a, P: Parser> {
    parser: &'a mut P,
    added: Vec<TokenKind>,
}

impl<P: Parser> Deref for IgnoreGuard<'_, P> {
    type Target = P;
    fn deref(&self) -> &P {
        self.parser
    }
}

impl<P: Parser> DerefMut for IgnoreGuard<'_, P> {
    fn deref_mut(&mut self) -> &mut P {
        self.parser
    }
}

impl<P: Parser> Drop for IgnoreGuard<'_, P> {
    fn drop(&mut self) {
        for k in &self.added {
            self.parser.core_mut().remove_ignored(k);
        }
    }
}

/// Implement [`Parser`] for a wrapper struct.
///
/// * `impl_parser!(MyParser, inner)` — other fields come from `Default`.
/// * `impl_parser!(MyParser { inner, my_state: false })` — explicit defaults.
#[macro_export]
macro_rules! impl_parser {
    ($name:ident, $field:ident) => {
        impl $crate::Parser for $name {
            fn core(&self) -> &$crate::BasicParser {
                &self.$field
            }
            fn core_mut(&mut self) -> &mut $crate::BasicParser {
                &mut self.$field
            }
            #[allow(clippy::needless_update)]
            fn from_core(core: $crate::BasicParser) -> Self {
                Self { $field: core, ..::core::default::Default::default() }
            }
        }
    };
    ($name:ident { $field:ident $(, $f:ident : $v:expr)* $(,)? }) => {
        impl $crate::Parser for $name {
            fn core(&self) -> &$crate::BasicParser {
                &self.$field
            }
            fn core_mut(&mut self) -> &mut $crate::BasicParser {
                &mut self.$field
            }
            fn from_core(core: $crate::BasicParser) -> Self {
                Self { $field: core $(, $f: $v)* }
            }
        }
    };
}
