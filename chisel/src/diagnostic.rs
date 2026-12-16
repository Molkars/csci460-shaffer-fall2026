use std::rc::Rc;

use crate::text::{align, center};
use crate::{Span, Spanned};

pub trait DiagnosticCode {
    fn id(&self) -> &str;
    fn template(&self) -> &str;
}

/// A rustc-style error report built with chained calls.
#[derive(Clone, Default)]
pub struct Diagnostic {
    title: Option<String>,
    code: Option<Rc<dyn DiagnosticCode>>,
    highlights: Vec<Span>,
    notes: Vec<String>,
    warning: bool,
}

impl std::fmt::Debug for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Diagnostic")
            .field("title", &self.title)
            .field("code", &self.code.as_ref().map(|c| c.id().to_string()))
            .field("notes", &self.notes)
            .finish()
    }
}

impl Diagnostic {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn title(mut self, t: impl Into<String>) -> Self {
        self.title = Some(t.into());
        self
    }
    /// report this as a warning: it is printed but does not fail a build
    pub fn warning(mut self) -> Self {
        self.warning = true;
        self
    }
    pub fn is_warning(&self) -> bool {
        self.warning
    }
    pub fn code(mut self, c: Rc<dyn DiagnosticCode>) -> Self {
        self.code = Some(c);
        self
    }
    pub fn highlight(mut self, s: &impl Spanned) -> Self {
        self.highlights.push(s.span().clone());
        self
    }
    pub fn note(mut self, n: impl Into<String>) -> Self {
        self.notes.push(n.into());
        self
    }

    pub fn get_title(&self) -> Option<&str> {
        self.title.as_deref()
    }
    pub fn get_code(&self) -> Option<&Rc<dyn DiagnosticCode>> {
        self.code.as_ref()
    }
    pub fn spans(&self) -> &[Span] {
        &self.highlights
    }
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        let max_no = self
            .highlights
            .iter()
            .map(|h| h.end.line.to_string().len())
            .max()
            .unwrap_or(0);
        let padding_len = align(2 + max_no, 4);
        let padding = " ".repeat(padding_len);
        let footer = " ".repeat(padding_len - 4);

        if self.title.is_some() || self.code.is_some() {
            out.push_str(&footer);
            out.push_str(if self.warning { " WARNING" } else { " ERROR" });
            if let Some(c) = &self.code {
                out.push_str(&format!("[{}]", c.id()));
            }
            if let Some(t) = &self.title {
                out.push_str(&format!(": {t}"));
            }
            out.push('\n');
        }

        for h in &self.highlights {
            let (sl, el) = (h.start.line, h.end.line);
            let (sc, ec) = (h.start.column, h.end.column);
            out.push_str(&format!(
                "{}--> {}:{}:{}\n",
                " ".repeat(padding_len - 1),
                h.source.id,
                sl,
                sc
            ));
            out.push_str(&format!("{padding}|\n"));
            for (i, line) in h.source.lines(sl, el).iter().enumerate() {
                let ln = sl + i;
                out.push_str(&format!(
                    "{}| {}\n",
                    center(padding_len, &ln.to_string()),
                    line
                ));
                let len = line.chars().count();
                let carets = if ln > sl && ln < el {
                    "^".repeat(len)
                } else if sl == el {
                    format!(
                        "{}{}",
                        " ".repeat(sc.saturating_sub(1)),
                        "^".repeat(ec.saturating_sub(sc))
                    )
                } else if ln == sl {
                    format!(
                        "{}{}",
                        " ".repeat(sc.saturating_sub(1)),
                        "^".repeat((len + 1).saturating_sub(sc))
                    )
                } else {
                    "^".repeat(ec.saturating_sub(1))
                };
                out.push_str(&format!("{padding}| {carets}\n"));
            }
            out.push_str(&format!("{padding}|\n"));
        }

        for note in &self.notes {
            for (i, line) in note.lines().enumerate() {
                if i == 0 {
                    out.push_str(&format!("{footer}note: {line}\n"));
                } else {
                    out.push_str(&format!("{padding}: {line}\n"));
                }
            }
        }
        out
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.render())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Location, Source};

    #[test]
    fn renders_single_line_highlight() {
        let src = Source::new("f", "let x = ;");
        let span = Span::new(src, Location::new(8, 1, 9), Location::new(9, 1, 10));
        let d = Diagnostic::new()
            .title("bad")
            .highlight(&span)
            .note("expected expr");
        let r = d.render();
        assert!(r.contains(" ERROR: bad"));
        assert!(r.contains("--> f:1:9"));
        assert!(r.contains("let x = ;"));
        assert!(r.contains("note: expected expr"));
        assert!(r.contains("|         ^"));
    }
}
