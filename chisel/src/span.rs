use std::rc::Rc;

use crate::{Location, Source, Token};

/// Anything that covers a region of a source.
pub trait Spanned {
    fn span(&self) -> &Span;

    fn start(&self) -> Location {
        self.span().start
    }
    fn end(&self) -> Location {
        self.span().end
    }
    fn source(&self) -> &Rc<Source> {
        &self.span().source
    }
    fn source_id(&self) -> &str {
        &self.span().source.id
    }
    fn raw_content(&self) -> String {
        let s = self.span();
        s.source.slice(s.start.index, s.end.index)
    }
}

#[derive(Clone, Debug)]
pub struct Span {
    pub source: Rc<Source>,
    pub start: Location,
    pub end: Location,
}

impl PartialEq for Span {
    fn eq(&self, o: &Self) -> bool {
        Rc::ptr_eq(&self.source, &o.source) && self.start == o.start && self.end == o.end
    }
}
impl Eq for Span {}

impl Span {
    pub fn new(source: Rc<Source>, start: Location, end: Location) -> Self {
        debug_assert!(
            start.index <= end.index,
            "span start {start} after end {end}"
        );
        Self { source, start, end }
    }

    /// One-column span at `loc`.
    pub fn at(source: Rc<Source>, loc: Location) -> Self {
        let end = Location::new(loc.index + 1, loc.line, loc.column + 1);
        Self {
            source,
            start: loc,
            end,
        }
    }

    /// Span from `self.start` through the end of `other`.
    pub fn through(&self, other: &impl Spanned) -> Span {
        let o = other.span();
        debug_assert!(self.end.index <= o.end.index);
        debug_assert!(Rc::ptr_eq(&self.source, &o.source));
        Span {
            source: self.source.clone(),
            start: self.start,
            end: o.end,
        }
    }

    pub fn through_loc(&self, end: Location) -> Span {
        Span::new(self.source.clone(), self.start, end)
    }
}

impl Spanned for Span {
    fn span(&self) -> &Span {
        self
    }
}

impl Spanned for Token {
    fn span(&self) -> &Span {
        &self.span
    }
}
