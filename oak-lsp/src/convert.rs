//! Conversions between chisel locations and LSP positions, and chisel
//! diagnostics to LSP diagnostics.
//!
//! chisel counts 1-based lines and columns in `char`s and also carries a
//! `char` index; LSP wants 0-based lines and UTF-16 code unit columns. All
//! conversions here go through the char index and a [`LineIndex`].

use std::collections::HashMap;

use chisel::{Diagnostic, Span};
use lsp_types::{
    DiagnosticRelatedInformation, DiagnosticSeverity, Location as LspLocation, NumberOrString,
    Position, Range, Url,
};

/// Line table over the chars of one document.
#[derive(Debug, Clone)]
pub struct LineIndex {
    chars: Vec<char>,
    /// char index of the first char of every line
    line_starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let mut line_starts = vec![0];
        for (i, &c) in chars.iter().enumerate() {
            if c == '\n' {
                line_starts.push(i + 1);
            }
        }
        Self { chars, line_starts }
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// The char index as an LSP position. Indices past the end (including
    /// chisel's end-of-input sentinel) clamp to the end of the document.
    pub fn position(&self, index: usize) -> Position {
        let index = index.min(self.chars.len());
        let line = self.line_starts.partition_point(|&s| s <= index) - 1;
        let start = self.line_starts[line];
        let col: usize = self.chars[start..index].iter().map(|c| c.len_utf16()).sum();
        Position::new(line as u32, col as u32)
    }

    pub fn range(&self, start: usize, end: usize) -> Range {
        Range::new(self.position(start), self.position(end.max(start)))
    }

    /// The char index of an LSP position, clamped to the line and document.
    pub fn char_index(&self, pos: Position) -> usize {
        let Some(&start) = self.line_starts.get(pos.line as usize) else {
            return self.chars.len();
        };
        let line_end = self
            .line_starts
            .get(pos.line as usize + 1)
            .map_or(self.chars.len(), |&e| e - 1);
        let mut units = 0u32;
        let mut i = start;
        while i < line_end && units < pos.character {
            units += self.chars[i].len_utf16() as u32;
            i += 1;
        }
        i
    }

    /// The text of a line, without its terminator.
    pub fn line_text(&self, line: u32) -> String {
        let Some(&start) = self.line_starts.get(line as usize) else {
            return String::new();
        };
        let end = self
            .line_starts
            .get(line as usize + 1)
            .map_or(self.chars.len(), |&e| e - 1);
        self.chars[start..end]
            .iter()
            .collect::<String>()
            .trim_end_matches('\r')
            .to_string()
    }
}

/// Range of a chisel span in `idx`.
pub fn span_range(idx: &LineIndex, span: &Span) -> Range {
    idx.range(span.start.index, span.end.index)
}

/// One file known to the diagnostics mapper, keyed by its chisel source id.
pub struct FileInfo {
    pub uri: Url,
    pub index: LineIndex,
    /// short name used when a diagnostic only touches this file
    pub label: String,
}

/// Convert chisel diagnostics to LSP diagnostics for the file whose source id
/// is `current`.
///
/// * the first span in the current file becomes the range; the other spans
///   (in any known file) become related information;
/// * notes are appended to the message;
/// * a diagnostic with no span in the current file is placed at the top of
///   the file with the location of its first span prefixed to the message, so
///   an error in an imported file is still visible;
/// * a diagnostic without spans is placed at the top of the file.
pub fn convert_diagnostics(
    diags: &[Diagnostic],
    current: &str,
    files: &HashMap<String, FileInfo>,
) -> Vec<lsp_types::Diagnostic> {
    let Some(cur) = files.get(current) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in diags {
        let spans = d.spans();
        let primary = spans.iter().position(|s| s.source.id == current);
        let mut message = d.get_title().unwrap_or("error").to_string();
        let range = match primary {
            Some(i) => span_range(&cur.index, &spans[i]),
            None => {
                if let Some(s) = spans.first() {
                    let label = files
                        .get(&s.source.id)
                        .map_or(s.source.id.as_str(), |f| f.label.as_str());
                    message = format!("{label}:{}:{}: {message}", s.start.line, s.start.column);
                }
                Range::default()
            }
        };
        for n in d.notes() {
            message.push_str("\nnote: ");
            message.push_str(n);
        }
        let related: Vec<_> = spans
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != primary && (primary.is_some() || *i != 0))
            .filter_map(|(_, s)| {
                let f = files.get(&s.source.id)?;
                Some(DiagnosticRelatedInformation {
                    location: LspLocation::new(f.uri.clone(), span_range(&f.index, s)),
                    message: "related location".to_string(),
                })
            })
            .collect();
        out.push(lsp_types::Diagnostic {
            range,
            severity: Some(if d.is_warning() {
                DiagnosticSeverity::WARNING
            } else {
                DiagnosticSeverity::ERROR
            }),
            code: d
                .get_code()
                .map(|c| NumberOrString::String(c.id().to_string())),
            source: Some("oakc".to_string()),
            message,
            related_information: (!related.is_empty()).then_some(related),
            ..Default::default()
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chisel::{Location, Source};

    #[test]
    fn positions_ascii() {
        let idx = LineIndex::new("ab\ncde\n\nf");
        assert_eq!(idx.position(0), Position::new(0, 0));
        assert_eq!(idx.position(2), Position::new(0, 2)); // the `\n`
        assert_eq!(idx.position(3), Position::new(1, 0));
        assert_eq!(idx.position(5), Position::new(1, 2));
        assert_eq!(idx.position(7), Position::new(2, 0));
        assert_eq!(idx.position(8), Position::new(3, 0));
        // clamp, including chisel's EOI sentinel
        assert_eq!(idx.position(9), Position::new(3, 1));
        assert_eq!(idx.position(usize::MAX), Position::new(3, 1));
    }

    #[test]
    fn positions_utf16() {
        // `é` is 1 unit, the emoji is a surrogate pair (2 units, 1 char)
        let idx = LineIndex::new("é😀x\nz");
        assert_eq!(idx.position(1), Position::new(0, 1));
        assert_eq!(idx.position(2), Position::new(0, 3));
        assert_eq!(idx.position(3), Position::new(0, 4));
        assert_eq!(idx.char_index(Position::new(0, 3)), 2);
        assert_eq!(idx.char_index(Position::new(0, 4)), 3);
        // the middle of a surrogate pair rounds up to after it
        assert_eq!(idx.char_index(Position::new(0, 2)), 2);
        assert_eq!(idx.char_index(Position::new(1, 0)), 4);
        assert_eq!(idx.char_index(Position::new(9, 0)), idx.len());
        assert_eq!(idx.char_index(Position::new(0, 99)), 3); // clamped to the `\n`
    }

    #[test]
    fn roundtrip() {
        let text = "a😀b\r\ncd\n";
        let idx = LineIndex::new(text);
        for i in 0..=idx.len() {
            assert_eq!(idx.char_index(idx.position(i)), i.min(idx.len()), "{i}");
        }
        assert_eq!(idx.line_text(0), "a😀b");
        assert_eq!(idx.line_text(1), "cd");
    }

    fn span(src: &std::rc::Rc<Source>, a: (usize, usize, usize), b: (usize, usize, usize)) -> Span {
        Span::new(
            src.clone(),
            Location::new(a.0, a.1, a.2),
            Location::new(b.0, b.1, b.2),
        )
    }

    fn files(srcs: &[(&std::rc::Rc<Source>, &str)]) -> HashMap<String, FileInfo> {
        srcs.iter()
            .map(|(s, name)| {
                (
                    s.id.clone(),
                    FileInfo {
                        uri: Url::parse(&format!("file:///tmp/{name}")).unwrap(),
                        index: LineIndex::new(&s.content()),
                        label: name.to_string(),
                    },
                )
            })
            .collect()
    }

    #[test]
    fn maps_title_notes_and_related() {
        let main = Source::new("main.oak", "A const = 1\nB const = zz\n");
        let core = Source::new("core.oak", "zz const = 1\n");
        let d = Diagnostic::new()
            .title("bad")
            .highlight(&span(&main, (12, 2, 1), (13, 2, 2)))
            .highlight(&span(&core, (0, 1, 1), (2, 1, 3)))
            .highlight(&span(&main, (0, 1, 1), (1, 1, 2)))
            .note("try harder");
        let out = convert_diagnostics(
            &[d],
            "main.oak",
            &files(&[(&main, "main.oak"), (&core, "core.oak")]),
        );
        assert_eq!(out.len(), 1);
        let o = &out[0];
        assert_eq!(
            o.range,
            Range::new(Position::new(1, 0), Position::new(1, 1))
        );
        assert_eq!(o.message, "bad\nnote: try harder");
        assert_eq!(o.severity, Some(DiagnosticSeverity::ERROR));
        let rel = o.related_information.as_ref().unwrap();
        assert_eq!(rel.len(), 2);
        assert!(rel[0].location.uri.as_str().ends_with("core.oak"));
        assert_eq!(rel[1].location.range.start, Position::new(0, 0));
    }

    #[test]
    fn first_span_elsewhere_is_prefixed_and_pinned_to_top() {
        let main = Source::new("main.oak", "x\n");
        let core = Source::new("core.oak", "\n\nq asm { }\n");
        let d = Diagnostic::new()
            .title("oops")
            .highlight(&span(&core, (2, 3, 1), (3, 3, 2)));
        let out = convert_diagnostics(
            &[d],
            "main.oak",
            &files(&[(&main, "main.oak"), (&core, "core.oak")]),
        );
        assert_eq!(out[0].range, Range::default());
        assert_eq!(out[0].message, "core.oak:3:1: oops");
        assert!(out[0].related_information.is_none());
    }

    #[test]
    fn spanless_diagnostic_and_eoi() {
        let main = Source::new("main.oak", "ab");
        let d1 = Diagnostic::new().title("no entry");
        let d2 = Diagnostic::new().title("eof").highlight(&Span::new(
            main.clone(),
            Location::EOI,
            Location::EOI,
        ));
        let out = convert_diagnostics(&[d1, d2], "main.oak", &files(&[(&main, "main.oak")]));
        assert_eq!(out[0].range, Range::default());
        assert_eq!(out[1].range.start, Position::new(0, 2));
    }

    #[test]
    fn real_compiler_diagnostics() {
        let src = "A const = 1 +\n\nB const = 2\n";
        let main = Source::new("t.oak", src);
        let out = oakc::compile_with(main.clone(), &[]);
        assert!(!out.diagnostics.is_empty());
        let lsp = convert_diagnostics(&out.diagnostics, "t.oak", &files(&[(&main, "t.oak")]));
        assert_eq!(lsp.len(), out.diagnostics.len());
        assert!(
            lsp.iter()
                .all(|d| d.range.start.line < 3 && !d.message.is_empty())
        );
    }
}
