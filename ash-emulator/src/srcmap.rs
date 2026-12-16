//! Reader for the source map `oakc --map` writes (format: `oakc::MAP_HEADER`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub addr: u32,
    pub file: usize,
    pub line: usize,
    pub func: String,
}

#[derive(Debug, Default)]
pub struct SourceMap {
    pub files: Vec<String>,
    /// source text per file (same index as `files`); empty if it could not be read
    pub sources: Vec<Vec<String>>,
    /// in address order; at one address the last entry is the innermost statement
    pub entries: Vec<Entry>,
    pub text_end: u32,
}

impl SourceMap {
    /// parse map text; `load` fetches a source file by the path written in the map
    pub fn parse(text: &str, load: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some("oakmap 1") {
            return Err("not an oak source map (expected `oakmap 1`)".into());
        }
        let mut m = SourceMap::default();
        let mut idx: BTreeMap<String, usize> = BTreeMap::new();
        for (n, l) in lines.enumerate() {
            let f: Vec<&str> = l.split('\t').collect();
            let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok();
            match f.as_slice() {
                ["text_end", a] => m.text_end = hex(a).ok_or("bad text_end")?,
                [a, file, line, func] => {
                    let i = *idx.entry(file.to_string()).or_insert_with(|| {
                        m.files.push(file.to_string());
                        m.sources.push(
                            load(file)
                                .map(|t| t.lines().map(str::to_string).collect())
                                .unwrap_or_default(),
                        );
                        m.files.len() - 1
                    });
                    m.entries.push(Entry {
                        addr: hex(a).ok_or_else(|| format!("map line {}: bad address", n + 2))?,
                        file: i,
                        line: line.parse().map_err(|_| format!("map line {}: bad line", n + 2))?,
                        func: func.to_string(),
                    });
                }
                [""] => {}
                _ => return Err(format!("map line {}: malformed", n + 2)),
            }
        }
        m.entries.sort_by_key(|e| e.addr); // stable
        Ok(m)
    }

    /// read a map file, finding sources relative to the map's directory, then the cwd
    pub fn from_file(path: &str) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
        let dir: PathBuf = Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default();
        Self::parse(&text, |f| {
            std::fs::read_to_string(dir.join(f)).or_else(|_| std::fs::read_to_string(f)).ok()
        })
    }

    /// the statement `pc` is in: the last entry at the greatest address <= pc
    pub fn lookup(&self, pc: u32) -> Option<&Entry> {
        if pc >= self.text_end {
            return None;
        }
        let n = self.entries.partition_point(|e| e.addr <= pc);
        self.entries[..n].last()
    }

    pub fn file_index(&self, file: &str) -> Option<usize> {
        self.files.iter().position(|f| f == file)
    }

    /// every address a line was compiled at (several for an unrolled `const for`)
    pub fn line_addrs(&self, file: usize, line: usize) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .entries
            .iter()
            .filter(|e| e.file == file && e.line == line)
            .map(|e| e.addr)
            .collect();
        v.dedup();
        v
    }

    /// the first line >= `line` that has code
    pub fn snap(&self, file: usize, line: usize) -> Option<usize> {
        self.entries
            .iter()
            .filter(|e| e.file == file && e.line >= line)
            .map(|e| e.line)
            .min()
    }

    pub fn has_code(&self, file: usize, line: usize) -> bool {
        self.entries.iter().any(|e| e.file == file && e.line == line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample() -> SourceMap {
        let text = "oakmap 1\ntext_end\t0x11a\n0x100\tt.oak\t1\tmain\n0x106\tt.oak\t2\tmain\n0x10c\tt.oak\t4\tmain\n0x112\tt.oak\t4\tmain\n0x118\tt.oak\t5\tmain\n";
        SourceMap::parse(text, |_| Some("a\nb\nc\nd\ne\n".into())).unwrap()
    }

    #[test]
    fn lookup_and_lines() {
        let m = sample();
        assert_eq!(m.lookup(0x100).unwrap().line, 1);
        assert_eq!(m.lookup(0x105).unwrap().line, 1);
        assert_eq!(m.lookup(0x112).unwrap().line, 4);
        assert!(m.lookup(0xff).is_none() && m.lookup(0x11a).is_none());
        assert_eq!(m.line_addrs(0, 4), vec![0x10c, 0x112]);
        assert_eq!(m.snap(0, 3), Some(4));
        assert_eq!(m.snap(0, 6), None);
        assert!(!m.has_code(0, 3));
        assert_eq!(m.sources[0].len(), 5);
        assert!(SourceMap::parse("nope", |_| None).is_err());
    }
}
