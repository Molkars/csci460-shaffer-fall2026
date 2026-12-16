use std::fmt;

use crate::Diagnostic;

macro_rules! diag_error {
    ($name:ident) => {
        #[derive(Clone, Debug)]
        pub struct $name {
            pub diagnostic: Diagnostic,
        }
        impl $name {
            pub fn new(diagnostic: Diagnostic) -> Self {
                Self { diagnostic }
            }
        }
        impl From<Diagnostic> for $name {
            fn from(diagnostic: Diagnostic) -> Self {
                Self { diagnostic }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.diagnostic.render())
            }
        }
        impl std::error::Error for $name {}
    };
}

diag_error!(TokenizeError);
diag_error!(ParseError);

/// Several diagnostics collected during error recovery.
#[derive(Clone, Debug)]
pub struct ParseErrors {
    pub diagnostics: Vec<Diagnostic>,
}

impl fmt::Display for ParseErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s: Vec<_> = self.diagnostics.iter().map(Diagnostic::render).collect();
        f.write_str(&s.join("\n"))
    }
}
impl std::error::Error for ParseErrors {}

pub type PResult<T> = Result<T, ParseError>;
