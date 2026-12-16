use std::rc::Rc;

use crate::{Location, Span, Token, TokenKind};

/// Immutable source text. Indices are `char` indices.
#[derive(Debug)]
pub struct Source {
    pub id: String,
    chars: Vec<char>,
}

impl Source {
    pub fn new(id: impl Into<String>, content: &str) -> Rc<Self> {
        Rc::new(Self {
            id: id.into(),
            chars: content.chars().collect(),
        })
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn char_at(&self, index: usize) -> Option<char> {
        self.chars.get(index).copied()
    }

    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Substring over `[start, end)`, clamped to the content.
    pub fn slice(&self, start: usize, end: usize) -> String {
        let end = end.min(self.chars.len());
        let start = start.min(end);
        self.chars[start..end].iter().collect()
    }

    pub fn content(&self) -> String {
        self.chars.iter().collect()
    }

    /// Location of the end of input: full index, but line/column of the last
    /// visible (non `\n`/`\r`) character.
    pub fn end_of_input(&self) -> Location {
        let mut loc = Location::default();
        let mut last_visible = loc;
        for &c in &self.chars {
            loc = loc.next(c);
            if c != '\n' && c != '\r' {
                last_visible = loc;
            }
        }
        Location::new(self.chars.len(), last_visible.line, last_visible.column)
    }

    pub fn soi(self: &Rc<Self>) -> Token {
        Token::new(
            Span::new(self.clone(), Location::SOI, Location::SOI),
            TokenKind::new("soi"),
        )
    }

    pub fn eoi(self: &Rc<Self>) -> Token {
        Token::new(
            Span::at(self.clone(), self.end_of_input()),
            TokenKind::new("eoi"),
        )
    }

    pub fn span(self: &Rc<Self>) -> Span {
        Span::new(self.clone(), Location::SOI, Location::EOI)
    }

    /// 1-based inclusive line range, like Java's `String.lines()` semantics
    /// (splits on `\n`, `\r\n`, `\r`; a trailing empty line is dropped).
    pub fn lines(&self, start_line: usize, end_line: usize) -> Vec<String> {
        let text = self.content();
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut it = text.chars().peekable();
        let mut any = false;
        while let Some(c) = it.next() {
            any = true;
            match c {
                '\n' => out.push(std::mem::take(&mut cur)),
                '\r' => {
                    if it.peek() == Some(&'\n') {
                        it.next();
                    }
                    out.push(std::mem::take(&mut cur));
                }
                _ => cur.push(c),
            }
        }
        if any && !cur.is_empty() {
            out.push(cur);
        }
        out.into_iter()
            .enumerate()
            .filter(|(i, _)| i + 1 >= start_line.max(1) && *i < end_line)
            .map(|(_, l)| l)
            .collect()
    }
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Source(id={})", self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eoi(s: &str) -> String {
        Source::new("t", s).eoi().span.start.display()
    }

    #[test]
    fn eoi_locations() {
        assert_eq!(eoi("1 +"), "1:4 (3)");
        assert_eq!(eoi("1 +\n"), "1:4 (4)");
        assert_eq!(eoi("a\nbb"), "2:3 (4)");
        assert_eq!(eoi(""), "1:1 (0)");
        assert_eq!(eoi("1 +\r\n"), "1:4 (5)");
    }

    #[test]
    fn lines() {
        let s = Source::new("t", "a\nb\nc\n");
        assert_eq!(s.lines(1, 1), ["a"]);
        assert_eq!(s.lines(2, 3), ["b", "c"]);
        assert!(s.lines(4, 4).is_empty());
        assert!(Source::new("t", "1 +\n").lines(2, 2).is_empty());
    }
}
