//! Position in a source: char index, 1-based line and column.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub index: usize,
    pub line: usize,
    pub column: usize,
}

impl Location {
    /// Start-of-input sentinel.
    pub const SOI: Location = Location {
        index: 0,
        line: 0,
        column: 0,
    };
    /// End-of-input sentinel.
    pub const EOI: Location = Location {
        index: usize::MAX,
        line: usize::MAX,
        column: usize::MAX,
    };

    pub const fn new(index: usize, line: usize, column: usize) -> Self {
        Self {
            index,
            line,
            column,
        }
    }

    pub fn is_sentinel(&self) -> bool {
        *self == Self::SOI || *self == Self::EOI
    }

    pub fn next(self, c: char) -> Self {
        if c == '\n' {
            Self::new(self.index + 1, self.line + 1, 1)
        } else {
            Self::new(self.index + 1, self.line, self.column + 1)
        }
    }

    pub fn next_str(self, s: &str) -> Self {
        s.chars().fold(self, Self::next)
    }

    pub fn prev(self, c: char) -> Self {
        debug_assert!(c != '\n');
        Self::new(self.index - 1, self.line, self.column - 1)
    }

    pub fn display(&self) -> String {
        if *self == Self::EOI {
            "EOF".into()
        } else if *self == Self::SOI {
            "SOF".into()
        } else {
            format!("{}:{} ({})", self.line, self.column, self.index)
        }
    }
}

impl Default for Location {
    fn default() -> Self {
        Self::new(0, 1, 1)
    }
}

impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}
