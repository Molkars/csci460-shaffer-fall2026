//! The ash binary format, see `docs/binary.md`.
//!
//! ```text
//! file:    [ header: 128 ][ section table: 32 * n ][ ...padding... ][ section data ]
//! memory:  section i lives at  codebase + section.base
//! file:    section i's bytes   header.base + section.base
//! ```
//!
//! All integers are little-endian.

use ash_util::Error;

pub const MAGIC: [u8; 4] = [0x7f, b'A', b'S', b'H'];
pub const HEADER_SIZE: usize = 128;
pub const SECTION_SIZE: usize = 32;
pub const NAME_SIZE: usize = 8;
/// alignment [`Binary::add_section`] gives each section
pub const PAGE_SIZE: u32 = 0x1000;
/// where the emulator puts code by default; the first page is its own
pub const CODEBASE: u32 = 0x1000;

// header field offsets
const H_ENTRY: usize = 4;
const H_BASE: usize = 8;
const H_COUNT: usize = 12;
const H_CODEBASE: usize = 16;

// section field offsets
const S_NAME: usize = 0;
const S_FILESIZE: usize = 8;
const S_MEMSIZE: usize = 12;
const S_BASE: usize = 16;
const S_PERM: usize = 20;

/// section permissions
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perm(pub u8);

impl Perm {
    pub const NONE: Perm = Perm(0);
    pub const R: Perm = Perm(1);
    pub const W: Perm = Perm(2);
    pub const X: Perm = Perm(4);
    pub const RX: Perm = Perm(1 | 4);
    pub const RW: Perm = Perm(1 | 2);
    const ALL: u8 = 7;

    pub fn contains(self, other: Perm) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Perm {
    type Output = Perm;
    fn bitor(self, o: Perm) -> Perm {
        Perm(self.0 | o.0)
    }
}

impl std::fmt::Display for Perm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (p, c) in [(Perm::R, 'r'), (Perm::W, 'w'), (Perm::X, 'x')] {
            write!(f, "{}", if self.contains(p) { c } else { '-' })?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// at most [`NAME_SIZE`] ASCII bytes
    pub name: String,
    pub perm: Perm,
    /// offset from the binary's `codebase` (in memory) and from the header's
    /// `base` (in the file)
    pub base: u32,
    /// bytes in memory, `data` followed by zeros; at least `data.len()`
    pub memsize: u32,
    /// the bytes stored in the file
    pub data: Vec<u8>,
}

impl Section {
    /// first address past the section, relative to the codebase
    pub fn end(&self) -> u64 {
        self.base as u64 + self.memsize as u64
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binary {
    /// absolute address execution starts at
    pub entry: u32,
    /// absolute address the program is loaded at
    pub codebase: u32,
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum BinaryError {
    #[error("file is too short: need {need} bytes, have {have}")]
    Truncated { need: usize, have: usize },
    #[error("bad magic number")]
    BadMagic,
    #[error("section table starts at {base}, inside the header and table (ends at {table_end})")]
    BadBase { base: u32, table_end: usize },
    #[error("too many sections: {0} (at most 255)")]
    TooManySections(usize),
    #[error("section name {0:?} must be 1 to 8 ASCII characters")]
    BadName(String),
    #[error("section `{0}` has unknown permission bits {1:#x}")]
    BadPerm(String, u8),
    #[error("section `{name}` stores {filesize} bytes but only has {memsize} in memory")]
    FileLargerThanMem {
        name: String,
        filesize: u32,
        memsize: u32,
    },
    #[error("section `{0}` does not fit in the address space")]
    AddressOverflow(String),
    #[error("sections `{0}` and `{1}` overlap in memory")]
    Overlap(String, String),
    #[error("entry point {0:#x} is not inside an executable section")]
    BadEntry(u32),
    #[error("section `{0}` does not fit in {1} bytes of memory")]
    OutOfMemory(String, usize),
}

fn align_up(n: u64, to: u64) -> u64 {
    n.div_ceil(to) * to
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

impl Binary {
    pub fn new(codebase: u32) -> Self {
        Self {
            entry: codebase,
            codebase,
            sections: Vec::new(),
        }
    }

    /// Append a section, placed at the next page boundary after the last one.
    /// `memsize` is raised to `data.len()` if smaller (use it for `.bss`).
    pub fn add_section(&mut self, name: &str, perm: Perm, data: Vec<u8>, memsize: u32) {
        let base = self
            .sections
            .iter()
            .map(Section::end)
            .max()
            .map_or(0, |end| align_up(end, PAGE_SIZE as u64)) as u32;
        let memsize = memsize.max(data.len() as u32);
        self.sections.push(Section {
            name: name.to_string(),
            perm,
            base,
            memsize,
            data,
        });
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// file offset of the section data, directly after the section table
    fn data_base(&self) -> usize {
        HEADER_SIZE + SECTION_SIZE * self.sections.len()
    }

    /// size of the encoded file
    pub fn size(&self) -> usize {
        let base = self.data_base();
        // sections with no file bytes (`.bss`) don't extend the file
        self.sections
            .iter()
            .filter(|s| !s.data.is_empty())
            .map(|s| base + s.base as usize + s.data.len())
            .max()
            .unwrap_or(0)
            .max(base)
    }

    pub fn validate(&self) -> Result<(), BinaryError> {
        if self.sections.len() > 255 {
            return Err(BinaryError::TooManySections(self.sections.len()));
        }
        for s in &self.sections {
            if s.name.is_empty()
                || s.name.len() > NAME_SIZE
                || !s.name.is_ascii()
                || s.name.contains('\0')
            {
                return Err(BinaryError::BadName(s.name.clone()));
            }
            if s.perm.0 & !Perm::ALL != 0 {
                return Err(BinaryError::BadPerm(s.name.clone(), s.perm.0));
            }
            if s.data.len() > s.memsize as usize {
                return Err(BinaryError::FileLargerThanMem {
                    name: s.name.clone(),
                    filesize: s.data.len() as u32,
                    memsize: s.memsize,
                });
            }
            if self.codebase as u64 + s.end() > u32::MAX as u64 + 1 {
                return Err(BinaryError::AddressOverflow(s.name.clone()));
            }
        }

        let mut by_base: Vec<&Section> = self.sections.iter().filter(|s| s.memsize > 0).collect();
        by_base.sort_by_key(|s| s.base);
        for w in by_base.windows(2) {
            if w[0].end() > w[1].base as u64 {
                return Err(BinaryError::Overlap(w[0].name.clone(), w[1].name.clone()));
            }
        }

        let entry = self.entry as u64;
        let ok = self.sections.iter().any(|s| {
            let start = self.codebase as u64 + s.base as u64;
            s.perm.contains(Perm::X) && (start..start + s.memsize as u64).contains(&entry)
        });
        if !ok {
            return Err(BinaryError::BadEntry(self.entry));
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, BinaryError> {
        self.validate()?;
        let base = self.data_base();
        let mut out = vec![0u8; self.size()];

        out[..4].copy_from_slice(&MAGIC);
        out[H_ENTRY..H_ENTRY + 4].copy_from_slice(&self.entry.to_le_bytes());
        out[H_BASE..H_BASE + 4].copy_from_slice(&(base as u32).to_le_bytes());
        out[H_COUNT] = self.sections.len() as u8;
        out[H_CODEBASE..H_CODEBASE + 4].copy_from_slice(&self.codebase.to_le_bytes());

        for (i, s) in self.sections.iter().enumerate() {
            let at = HEADER_SIZE + i * SECTION_SIZE;
            let e = &mut out[at..at + SECTION_SIZE];
            e[S_NAME..S_NAME + s.name.len()].copy_from_slice(s.name.as_bytes());
            e[S_FILESIZE..S_FILESIZE + 4].copy_from_slice(&(s.data.len() as u32).to_le_bytes());
            e[S_MEMSIZE..S_MEMSIZE + 4].copy_from_slice(&s.memsize.to_le_bytes());
            e[S_BASE..S_BASE + 4].copy_from_slice(&s.base.to_le_bytes());
            e[S_PERM] = s.perm.0;

            if !s.data.is_empty() {
                let start = base + s.base as usize;
                out[start..start + s.data.len()].copy_from_slice(&s.data);
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, BinaryError> {
        let need = |need: usize| {
            if bytes.len() < need {
                Err(BinaryError::Truncated {
                    need,
                    have: bytes.len(),
                })
            } else {
                Ok(())
            }
        };
        need(HEADER_SIZE)?;
        if bytes[..4] != MAGIC {
            return Err(BinaryError::BadMagic);
        }
        let entry = u32_at(bytes, H_ENTRY);
        let base = u32_at(bytes, H_BASE);
        let count = bytes[H_COUNT] as usize;
        let codebase = u32_at(bytes, H_CODEBASE);

        let table_end = HEADER_SIZE + count * SECTION_SIZE;
        need(table_end)?;
        if (base as usize) < table_end {
            return Err(BinaryError::BadBase { base, table_end });
        }

        let mut sections = Vec::with_capacity(count);
        for i in 0..count {
            let at = HEADER_SIZE + i * SECTION_SIZE;
            let e = &bytes[at..at + SECTION_SIZE];
            let raw_name = &e[S_NAME..S_NAME + NAME_SIZE];
            let len = raw_name.iter().position(|&b| b == 0).unwrap_or(NAME_SIZE);
            if raw_name[len..].iter().any(|&b| b != 0) || !raw_name[..len].is_ascii() {
                return Err(BinaryError::BadName(
                    String::from_utf8_lossy(raw_name).into_owned(),
                ));
            }
            let name = String::from_utf8_lossy(&raw_name[..len]).into_owned();
            let filesize = u32_at(e, S_FILESIZE);
            let memsize = u32_at(e, S_MEMSIZE);
            let sbase = u32_at(e, S_BASE);

            let start = base as usize + sbase as usize;
            let end = start + filesize as usize;
            // an empty section has no bytes to find, wherever its base is
            let data = if filesize == 0 {
                Vec::new()
            } else {
                need(end)?;
                bytes[start..end].to_vec()
            };
            sections.push(Section {
                name,
                perm: Perm(e[S_PERM]),
                base: sbase,
                memsize,
                data,
            });
        }

        let bin = Binary {
            entry,
            codebase,
            sections,
        };
        bin.validate()?;
        Ok(bin)
    }

    /// The loader: copy every section into `memory` at `codebase + base`,
    /// zero-filling up to its `memsize`. Returns the entry address.
    pub fn load_into(&self, memory: &mut [u8]) -> Result<u32, BinaryError> {
        self.validate()?;
        for s in &self.sections {
            let start = self.codebase as usize + s.base as usize;
            let end = start + s.memsize as usize;
            if end > memory.len() {
                return Err(BinaryError::OutOfMemory(s.name.clone(), memory.len()));
            }
            memory[start..start + s.data.len()].copy_from_slice(&s.data);
            memory[start + s.data.len()..end].fill(0);
        }
        Ok(self.entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &[u8]) -> Binary {
        let mut b = Binary::new(CODEBASE);
        b.add_section(".text", Perm::RX, bytes.to_vec(), 0);
        b
    }

    #[test]
    fn layout_constants() {
        assert_eq!(MAGIC, *b"\x7fASH");
        assert_eq!(HEADER_SIZE, 128);
        assert_eq!(SECTION_SIZE, 32);
    }

    #[test]
    fn empty_binary_is_just_a_header_but_cannot_start() {
        let b = Binary::new(CODEBASE);
        assert_eq!(b.size(), 128);
        assert_eq!(b.encode(), Err(BinaryError::BadEntry(CODEBASE)));
    }

    #[test]
    fn sizes() {
        // header + one table entry + data
        let b = text(&[1, 2, 3, 4]);
        assert_eq!(b.size(), 128 + 32 + 4);
        assert_eq!(b.encode().unwrap().len(), b.size());

        // two sections: table grows by 32; the second starts a page after the first
        let mut b = text(&[0; 10]);
        b.add_section(".data", Perm::RW, vec![9; 5], 0);
        assert_eq!(b.sections[1].base, 0x1000);
        // the file is padded so section 2's bytes sit at header.base + 0x1000
        assert_eq!(b.size(), 128 + 64 + 0x1000 + 5);
        assert_eq!(b.encode().unwrap().len(), b.size());
    }

    #[test]
    fn bss_takes_no_file_space() {
        let mut b = text(&[0; 4]);
        b.add_section(".bss", Perm::RW, vec![], 0x4000);
        assert_eq!(b.sections[1].memsize, 0x4000);
        // no data, so nothing past the text bytes
        assert_eq!(b.encode().unwrap().len(), 128 + 64 + 4);
    }

    #[test]
    fn add_section_aligns_to_pages() {
        let mut b = text(&vec![0; 0x1001]);
        b.add_section(".a", Perm::R, vec![1], 0);
        b.add_section(".b", Perm::R, vec![1], 0x2001);
        b.add_section(".c", Perm::R, vec![1], 0);
        let bases: Vec<_> = b.sections.iter().map(|s| s.base).collect();
        assert_eq!(bases, [0, 0x2000, 0x3000, 0x6000]);
    }

    #[test]
    fn header_and_table_field_offsets() {
        let mut b = text(&[0xAA, 0xBB]);
        b.add_section(".data", Perm::RW, vec![0xCC], 16);
        b.entry = 0x1000;
        let f = b.encode().unwrap();

        assert_eq!(&f[0..4], b"\x7fASH");
        assert_eq!(u32_at(&f, 4), 0x1000); // entry
        assert_eq!(u32_at(&f, 8), 128 + 64); // base = file offset of section data
        assert_eq!(f[12], 2); // #sections
        assert_eq!(u32_at(&f, 16), CODEBASE);
        assert!(f[13..16].iter().all(|&b| b == 0));
        assert!(f[20..128].iter().all(|&b| b == 0));

        let s0 = &f[128..160];
        assert_eq!(&s0[0..8], b".text\0\0\0");
        assert_eq!(u32_at(s0, 8), 2); // filesize
        assert_eq!(u32_at(s0, 12), 2); // memsize
        assert_eq!(u32_at(s0, 16), 0); // base
        assert_eq!(s0[20], 0b101); // r-x
        assert!(s0[21..].iter().all(|&b| b == 0));

        let s1 = &f[160..192];
        assert_eq!(&s1[0..8], b".data\0\0\0");
        assert_eq!(u32_at(s1, 8), 1);
        assert_eq!(u32_at(s1, 12), 16);
        assert_eq!(u32_at(s1, 16), 0x1000);
        assert_eq!(s1[20], 0b011); // rw-

        // data at header.base + section.base
        assert_eq!(&f[192..194], [0xAA, 0xBB]);
        assert_eq!(f[192 + 0x1000], 0xCC);
    }

    #[test]
    fn roundtrip() {
        let mut b = text(&[1, 2, 3, 4, 5, 6]);
        b.add_section(".rodata", Perm::R, b"hi\0".to_vec(), 0);
        b.add_section(".bss", Perm::RW, vec![], 64);
        let back = Binary::decode(&b.encode().unwrap()).unwrap();
        assert_eq!(back, b);
    }

    #[test]
    fn decode_rejects_bad_files() {
        let good = text(&[1, 2, 3, 4]).encode().unwrap();

        assert!(matches!(
            Binary::decode(&good[..100]),
            Err(BinaryError::Truncated { .. })
        ));
        assert!(matches!(
            Binary::decode(&good[..good.len() - 1]),
            Err(BinaryError::Truncated { .. })
        ));

        let mut f = good.clone();
        f[0] = 0;
        assert_eq!(Binary::decode(&f), Err(BinaryError::BadMagic));

        // data pointer inside the table
        let mut f = good.clone();
        f[8..12].copy_from_slice(&130u32.to_le_bytes());
        assert!(matches!(
            Binary::decode(&f),
            Err(BinaryError::BadBase { .. })
        ));

        // filesize larger than memsize
        let mut f = good.clone();
        f[128 + 8..128 + 12].copy_from_slice(&9u32.to_le_bytes());
        assert!(Binary::decode(&f).is_err());

        // entry outside any executable section
        let mut f = good.clone();
        f[4..8].copy_from_slice(&0x9000u32.to_le_bytes());
        assert_eq!(Binary::decode(&f), Err(BinaryError::BadEntry(0x9000)));

        // unknown permission bit
        let mut f = good.clone();
        f[128 + 20] = 0x80 | 5;
        assert!(matches!(Binary::decode(&f), Err(BinaryError::BadPerm(..))));

        // section count claims more table than the file has
        let mut f = good;
        f[12] = 200;
        assert!(matches!(
            Binary::decode(&f),
            Err(BinaryError::Truncated { .. })
        ));
    }

    #[test]
    fn validate_catches_layout_mistakes() {
        let mut b = text(&[0; 8]);
        b.sections[0].name = "toolongname".into();
        assert!(matches!(b.validate(), Err(BinaryError::BadName(_))));

        let mut b = text(&[0; 8]);
        b.sections[0].name = String::new();
        assert!(matches!(b.validate(), Err(BinaryError::BadName(_))));

        let mut b = text(&[0; 0x20]);
        b.add_section(".data", Perm::RW, vec![0; 4], 0);
        b.sections[1].base = 0x10; // inside .text
        assert_eq!(
            b.validate(),
            Err(BinaryError::Overlap(".text".into(), ".data".into()))
        );

        let mut b = text(&[0; 4]);
        b.codebase = u32::MAX - 2;
        b.entry = b.codebase;
        assert!(matches!(b.validate(), Err(BinaryError::AddressOverflow(_))));

        // entry in a non-executable section
        let mut b = text(&[0; 4]);
        b.sections[0].perm = Perm::R;
        assert!(matches!(b.validate(), Err(BinaryError::BadEntry(_))));
    }

    #[test]
    fn loader_copies_and_zero_fills() {
        let mut b = text(&[1, 2, 3, 4]);
        b.add_section(".data", Perm::RW, vec![7, 7], 6);
        b.add_section(".bss", Perm::RW, vec![], 4);
        let mut mem = vec![0xFFu8; 0x4000];
        assert_eq!(b.load_into(&mut mem), Ok(CODEBASE));

        // boot page untouched
        assert!(mem[..0x1000].iter().all(|&x| x == 0xFF));
        assert_eq!(&mem[0x1000..0x1004], [1, 2, 3, 4]);
        // .data at +0x1000: file bytes, then zero fill up to memsize
        assert_eq!(&mem[0x2000..0x2006], [7, 7, 0, 0, 0, 0]);
        assert_eq!(mem[0x2006], 0xFF);
        // .bss entirely zeroed
        assert_eq!(&mem[0x3000..0x3004], [0, 0, 0, 0]);
        // gaps between sections are left alone
        assert_eq!(mem[0x1004], 0xFF);
    }

    #[test]
    fn loader_checks_memory_bounds() {
        let b = text(&[0; 8]);
        let mut mem = vec![0u8; 0x1004];
        assert!(matches!(
            b.load_into(&mut mem),
            Err(BinaryError::OutOfMemory(..))
        ));
        let mut mem = vec![0u8; 0x1008];
        assert!(b.load_into(&mut mem).is_ok());
    }

    #[test]
    fn perm_display() {
        assert_eq!(Perm::RX.to_string(), "r-x");
        assert_eq!(Perm::RW.to_string(), "rw-");
        assert_eq!((Perm::R | Perm::W | Perm::X).to_string(), "rwx");
        assert_eq!(Perm::NONE.to_string(), "---");
    }
}
