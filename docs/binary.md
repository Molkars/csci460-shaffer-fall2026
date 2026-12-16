# Ash Binary Format

An ash binary has a simple format. It has a 128-byte program header followed by
a section table and the section data. All integers are little-endian. The
reference implementation is `ash_asm::binary`.

## Program Header

```
0              3 4            7 8     11 12         13   15 16         19 20   127
[ MAGIC HEADER ] [ entrypoint ] [ base ] [ #sections ] [ - ] [ codebase ] [ - ]
  (0x7f A S H)    absolute       file     1 byte        0     load          0
                  address        offset                       address
                                 of section
                                 data
```

- `entrypoint`: absolute address execution starts at. It must be inside an
  executable section.
- `base`: file offset of the section data. The section table is always right
  after the header (at 128), so `base >= 128 + 32 * #sections`; the writer
  uses exactly that.
- `#sections`: at most 255.
- `codebase`: the address in memory the program is loaded at (the emulator
  uses `0x1000`; the first page holds the boot block).

## Section Table

`#sections` entries of 32 bytes, starting at offset 128.

```
0      7 8         11 12       15 16    19         20             21   31
[ name ] [ filesize ] [ memsize ] [ base ]         [ perm flags ] [ ... ]
 ASCII,   size in bin  size in mem  offset of the   r=1 w=2 x=4    0
 NUL      to copy      to 0 fill    section
 padded
```

`base` is relative to the program, and is used twice:

- in the file the section's bytes are at `header.base + section.base`;
- in memory the section is at `codebase + section.base`.

A loader copies `filesize` bytes, then zero fills up to `memsize`
(`filesize <= memsize`). A section with `filesize == 0` (`.bss`) stores
nothing in the file, so it doesn't make the file longer.

Because `base` is shared, a section placed on a later page leaves a gap in the
file as well as in memory. `Binary::add_section` aligns each section to
`0x1000`, so put sections with file data first and `.bss` last.

## Validity

A binary is rejected if: the magic is wrong or the file is truncated; `base`
points into the header or table; a name is empty, longer than 8 bytes or not
ASCII; permission bits other than `rwx` are set; `filesize > memsize`; a
section would pass the end of the 32-bit address space; two sections overlap
in memory; or the entry point is not inside an executable section.

## Sizes

| what                         | bytes                               |
| ---------------------------- | ----------------------------------- |
| header                       | 128                                 |
| section table entry          | 32                                  |
| file with one `.text` of `n` | `128 + 32 + n`                      |
| file                         | `max(header.base + base + filesize)` |
