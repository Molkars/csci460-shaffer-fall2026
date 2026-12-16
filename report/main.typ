#import "@preview/ilm:3.1.0": *

#set text(lang: "en")

#import "figures/diagrams.typ": address-and-pte, page-table-structure, trap-path
#import "figures/gosper.typ": gosper
#import "figures/memheat.typ": memheat

#show: ilm.with(
  title: [Ash: A Pedagogical Assembly Language & Operating System],
  authors: (
    "Dillon Shaffer"
  ),
  date: datetime(year: 2026, month: 12, day: 14),
  chapter-pagebreak: false,
  abstract: [
    For my final project, I decided to implement a custom instruction-set
    architecture (ISA) that I call "Ash." This is a simple ISA designed to make
    my life easier for implementing an operating system. Since an operating
    system is so dependent on the hardware it runs on, I decided that for
    simplicity I would also implement an emulator, a custom CPU effectively, for
    the ISA. This CPU has simple privilege modes & supports "hardware" paging as
    a result. On that machine I wrote a kernel in Oak, a small systems language
    built for Ash. It runs separate user processes in their own address spaces,
    handles system calls and page faults (bringing pages back from swap on
    demand), and shares the CPU between a shell and a Game of Life program with
    a timer.

    Source code: #link("https://github.com/Molkars/csci460-shaffer-fall2026")[`github.com/Molkars/csci460-shaffer-fall2026`]
  ],
)

// Display cover page.
#cover-page()

// The Gosper gun from os/gol.oak, before the table of contents.
#page(align(center + horizon, gosper()))

// Display table of contents.
#outline()

// ---- Two-column body --------------------------------------------------------
// Everything below this point flows in two columns. The cover page, abstract and
// table of contents above stay single-column. `set page` starts a fresh page.
#set page(columns: 2)
#set columns(gutter: 1.5em)
#set text(size: 10.5pt)
#set par(justify: true, leading: 0.6em, spacing: 1em)
#show heading.where(level: 1): set text(size: 17pt)
#show heading.where(level: 2): set text(size: 13pt)
#show heading.where(level: 3): set text(size: 10.5pt)

// Float that spans both columns, placed at the top of the page. Use it for large
// figures and tables:
//   #wide(figure(image("shot.png"), caption: [Emulator screenshot]))
//   #wide(figure(table(columns: 4, [..]), caption: [Instruction formats]))
#let wide(body) = place(top + center, scope: "parent", float: true, body)

// Compact, highlighted source excerpt for code figures.
#let code-block(body, size: 8pt) = {
  set raw(theme: "figures/code.tmTheme")
  block(
    fill: rgb("#fafafa"), stroke: 0.5pt + luma(215), radius: 2pt,
    inset: (x: size * 0.7, y: 5pt), align(left, text(size: size, body)),
  )
}

// Oak excerpts, highlighted ahead of time with the tree-sitter grammar
// (render_code_figures.py). Colours match figures/code.tmTheme.
#import "figures/oak-excerpts.typ" as oak
#let oak-colors = (
  "comment": rgb("#9a9ca5"),
  "keyword": rgb("#a626a4"),
  "function.macro": rgb("#383a42"),
  "function": rgb("#2f6fe4"),
  "number": rgb("#b76b01"),
  "string": rgb("#3f9a3c"),
)
#let oak-token((s, name)) = {
  let s = s.replace(" ", "\u{00A0}")
  if name == none { return s }
  let key = oak-colors.keys().find(k => name == k or name.starts-with(k + "."))
  if key == none { return s }
  text(
    fill: oak-colors.at(key),
    weight: if key == "keyword" { "bold" } else { "regular" },
    style: if key == "comment" { "italic" } else { "normal" },
    s,
  )
}
#let oak-block(lines, size: 8pt) = code-block(size: size, text(
  font: ("IBM Plex Mono", "DejaVu Sans Mono"), fill: rgb("#383a42"),
  par(justify: false, leading: 0.45em, lines.map(l => l.map(oak-token).join()).join(linebreak())),
))

= Introduction

I've built ISAs, assembly languages, and programming languages before, but I'd
never tried to write the part that actually runs programs. For this project, I
wanted to understand how an operating system works by building one myself.

I have worked on a multitude of previous projects in this area. I've built
numerous custom programming and scripting languages, completely from my own
imagination. For Assignment 1 of this class, I built
#link("https://molkars.github.io/flip-lang/")[FLIP] by hand and had Claude make
a site for it. I've built multiple emulators. I was a significant contributor to
the #link("https://github.com/styx-emulator/styx-emulator")[Styx Emulator], and
while I got to work on a few hardware features in an MMU implementation, I
focused primarily on emulator tasks.

I also inspired Carson Gross, a professor here at Montana State University, to
develop
#link("https://mtmc.cs.montana.edu/")[Montana Mini Computer (MTMC)] and `x366`,
an x86-inspired assembly language for use in his CSCI 366 -- Computer Systems
class. (The name `x366` was my idea!) This push was driven by the lack of
familiarity students had with assembly code going into CSCI 476 -- Computer
Security taught by my Ph.D. advisor Matthew Revelle.

Along with all of these emulator projects, I've also designed and built
innumerable programming and scripting languages, including a C compiler for the
little-man-stack-machine
(LMSM) and the x366 emulator. I've also built a wealth of custom programming
languages targeting everything from LLVM bytecode, QBE bytecode, the JVM,
Web-Assembly, native-x86 NASM, and JavaScript. Safe to say, developer
tools--compilers, emulators, and operating systems--are areas of interest for
me.

While I've built many lexers, parsers, compilers, and emulators, I've mostly
glossed over the details of an operating system. So, for this final project, I
wanted to explore paging and process management. I also hoped to get to file
and I/O management, but building an OS turned out to be harder than I expected!

These goals led me to build Ash, a small ISA and emulator with privilege modes
and paging. I had Claude help me build Oak, an assembly/programming language
for writing the kernel, but I manually built out the Ash instruction layout,
semantics, and implementation. The kernel now creates separate user processes,
maps their memory, handles system calls and page faults, and shares CPU time
between them with a timer. The shell remains usable while a Game of Life
program draws a Gosper glider gun above it. I did not reach a persistent file
system; the shell reads files embedded in the kernel image. This report walks
through the pieces I built, how they work together, and what I still want to
test and improve.

= Background

An OS needs a few things from the CPU before it can do much. The instruction
set defines how programs use memory and control the machine, but the CPU also
has to stop ordinary programs from changing things that belong to the kernel.
Privilege modes provide that boundary. Ash has three privilege modes: boot,
kernel, and user; boot code starts with direct access to physical memory, and
the kernel sets up a page directory and table before switching to kernel mode.

Paging lets a program use virtual addresses instead of referring directly to
physical memory. The CPU divides an address into a page number and an offset,
then uses page tables to find the physical frame that holds the page. Page table
entries can also say whether a page is present, writable, or accessible to user
code. Ash uses 4 KiB pages and a two-level structure made of a page directory
and page tables. If an address has no mapping, the CPU raises a page fault. If
the mapping exists but the access is not allowed, it raises a protection fault.

Memory protection is only part of the picture. A system call or fault needs to
transfer control to the kernel so it can decide what happens next. To run
multiple processes, the kernel also needs to keep track of each one's state,
including its registers, program counter, stack, and address space. Switching
processes means saving that state, choosing another process, and restoring its
state. The part that chooses which process runs next is the scheduler. Together,
these mechanisms are what let an OS manage programs rather than just start one.

The broad jobs of an operating system include managing processes, memory, and
I/O while giving programs a consistent way to ask for those resources
@stallings2018operating. Those jobs are easy to list and much harder to connect.
For example, protecting one process's memory is a paging problem, but giving
that process a turn on the CPU is a scheduling problem. A context switch touches
both: the kernel has to restore the right registers and use the address space
belonging to the process it selected. This is why I wanted to build enough of
the machine and the kernel to see the pieces meet at a real interface.

= Methods

I began implementing an initial version of this project using the C programming
language for my emulator implementation. I've done this in the past and while
it worked well enough, it was hard to maintain as I needed to add new
instructions, interrupts, and address translation. I also started to have some
frustrations with the ASH assembly language as I tried to link in the Oak
programming language as constants and statics weren't built or shared. I had
wanted to write this project mostly by hand going in so I really understood
everything that was going on. I got to the point with version 1 where I thought
that I had understand address translation, the paging & permission
infrastructure in the CPU, and certainly the compiler & assembler that with
version two I decided that I would only write the ISA, Emulator, and kernel
code by hand. I then decided that Claude would build the Oak programming
language for me. My motivation for this was that I already knew how to build
out the lexer, parser, compiler, and assembler and for sake of my own time and
sanity I decided that I would focus on what I wanted to learn on this project
and let Claude assist me with the rest.

The current implementation is a collection of small tools that feed into one
another. Oak source goes through `oakc`, which emits Ash assembly. The
assembler turns that assembly into a binary image, and the emulator loads the
image and executes it. The kernel in `os/os.oak` is the main program I use to
exercise this path. I can inspect a problem at each boundary: the Oak source,
the generated assembly, the encoded instructions, or the emulator state. That
made it easier to work out whether a failure came from the language, the
assembler, the CPU model, or the kernel itself.

The Rust code is divided along those boundaries. `ash-asm` defines the
instruction set and assembler, `oakc` compiles Oak, and `ash-emulator` executes
Ash programs. The assembler and `oakc` both parse with `chisel`, a tokenizer
and parser toolkit that Claude ported to Rust from the Java version I wrote by
hand for the Notch templating language @notch. A separate binary module
records the entry point and sections such as code and data. This separation is useful because the same instruction
description is shared by the assembler and emulator: an instruction should not
mean one thing while assembling and another while executing. It also lets me
test instruction behavior without requiring the entire operating system to
boot first.

I tried to build the hardware support from the bottom up. Basic arithmetic,
loads, stores, calls, and jumps came first. Control registers, privilege
checks, and paging made it possible to cross the boundary between an ordinary
program and the kernel. Only after those pieces existed could the kernel set
up page tables and an interrupt vector. Process management sits above that
foundation, since a context switch needs both a saved CPU state and an address
space to switch to. This ordering explains why a large part of the project is
tooling and machine design even though my original goal was to study an OS.

== Boot Sequence

The boot sequence is where the parts of the project first have to agree. The
emulator begins with physical memory, places the OS image in it, writes the
memory size at address zero, and sets the program counter to the binary's
entry point. The kernel's `_entry` function reads that size and puts it in a
static variable. It also sets a stack pointer before calling an ordinary Oak
function. This is the first point where the compiler's calling convention
matters: a function call needs a valid stack even though no OS service exists
yet to create one.

The next step is `setup_page_tables`. It calculates the number of physical
frames from the memory size and the number of page-table pages needed to
describe those frames. The assembler supplies an `IMAGE_END` symbol, so the
kernel can place its page tables after its own image. This avoids hard-coding
the end of the kernel in the source. It also shows a useful relationship
between the tools: the compiler and assembler decide where the image ends,
and the kernel uses that decision when it begins managing memory.

The kernel fills the directory entries that point to those tables, then maps
the frames already occupied by the image and tables. It leaves address zero
unmapped and makes the data region writable. The table array doubles as the
frame allocator's view of which frames are already taken. The kernel then
fills 32 interrupt-vector slots with the address of its trap entry routine
and writes the vector table address to a control register. Only after these
pieces are in place does it load the page-directory register and enter kernel
mode. From that instruction onward, even the kernel's own loads and stores
have to pass translation.

The current `_entry` initializes the syscall table, calls `boot()` to create
the first processes, and calls `start()` to choose one. The return path enters
user mode with its saved context, and a timer interrupts user code after a
quantum. This was a satisfying change from the earlier version that halted
right after setting up paging: the boot sequence now leads to real programs.

== Program Image

An Ash image begins with a 128-byte header followed by a table of 32-byte
section records. The header identifies the file as an Ash binary and records
the entry point. A section record includes a name, the number of bytes stored
in the file, the number of bytes needed in memory, an offset, and permission
flags. Code, initialized data, and zero-filled data can therefore be
represented differently. The zero-filled area needs memory when the program
runs, but the file only needs to record its size. The loader copies the stored
bytes and fills the remainder with zeroes.

The assembler places sections on 4 KiB boundaries. That choice matches the
page size and makes it easier for the kernel to apply different permissions
to code and data. It also means the image's layout matters to early paging:
the kernel must map not just the instructions it is executing but also the
stack, statics, and page tables it will touch immediately after enabling
translation. The `IMAGE_END` and `DATA_START` symbols connect section layout
back to the kernel source. The kernel uses them to locate table storage and
to decide where writable mappings begin.

The emulator loads the OS image before handing control to the kernel. The
kernel's `create_proc` now reads embedded Ash images, allocates and maps their
sections, gives each program a stack, and initializes its first user-mode
context. File-backed section pages are copied to frames; zero-only pages can
wait until first use. I can see the same binary format serving two stages:
emulator loading the kernel and kernel loading a user process.

== The Ash ISA

I designed Ash to be small enough that I could understand the whole machine,
but not so small that the kernel would have to do everything through awkward
workarounds. It has 32-bit data and addresses. The programmer-visible data
registers are `d0` through `d4`; `pc` holds the instruction address, `sp` the
stack pointer, and `fp` a frame pointer. There is also a flags register for
conditions and arithmetic carry. A call pushes its return address, and `ret`
pops it, so compiled Oak functions can use a normal stack even though the
machine is deliberately simple.

Most instructions begin with a 16-bit word. Register operands and small
immediates fit in that word; instructions needing a full 32-bit constant or
address use extension words. For example, a short conditional jump can encode
a nearby relative target without carrying a full address, while an absolute
jump has room for a 32-bit target. The assembler handles labels and emits the
little-endian encoding that the emulator reads. This is a modest instruction
set, but it has the operations needed by the kernel: word and byte accesses,
arithmetic, comparisons, conditional branches, calls, and returns.

I came up with the bit-pattern layout as a way to write down an instruction
once and still see its encoding at a glance. Each declaration has a name,
typed operands, and a 16-bit pattern. The `0` and `1` characters are fixed
bits; letters such as `a` and `b` mark data-register fields, `c` marks a
control-register field, and `i` marks an immediate field. A suffix such as
`+2` says that two more 16-bit words follow the first one. The declarations in @fig:instructions include both a register move and a full 32-bit immediate.

#wide[#figure(
  code-block(```rust
  instructions! {
      Ctlr(ControlRegister): "1000 0001 0000 cccc";
      Ctlw(ControlRegister): "1000 0001 0001 cccc";
      Mov32(DataRegister, DataRegister): "0000 0000 aaaa bbbb";
      MovImm32(DataRegister, u32): "0000 0011 aaaa 0000 +2";
  }
  ```),
  kind: image,
  caption: [Selected instruction declarations from `ash-asm/src/lib.rs`.],
) <fig:instructions>]

I wanted Rust procedural macros to turn that layout into the repetitive
parts of an ISA implementation. The `instructions!` macro parses the patterns,
checks that each one is 16 bits long, verifies that operand fields are
contiguous and have the right register types, and checks that any extension
words match the declared operand types. It then generates typed instruction
values, encode and decode functions, an instruction length, and metadata
containing the mnemonic, description, bit mask, and operand kinds. Each generated type implements the `Instruction` trait (@fig:trait), and its metadata is a constant the macro builds (@fig:macro-info).

#wide(grid(
  columns: (1fr, 1fr),
  column-gutter: 1.5em,
  align: bottom,
  [#figure(
    code-block(```rust
    impl Instruction for #name {
        const INFO: InstructionInfo = InstructionInfo {
            name: #ident,
            mnemonic: #mnemonic,
            desc: #desc,
            mask: #mask,
            value: #value,
            operands: &[#(#operand_kinds),*],
            // decode and build closures
        };
    }
    ```),
    kind: image,
    caption: [The procedural macro generates metadata for each instruction.],
  ) <fig:macro-info>],
  [#figure(
    code-block(```rust
    pub trait Instruction: Sized {
        const INFO: InstructionInfo;
        fn matches(insr: u16) -> bool {
            (insr & Self::INFO.mask) == Self::INFO.value
        }
        /// length in 16-bit words
        fn size(&self) -> u32;
        fn encode(&self, bytes: &mut Vec<u8>)
            -> Result<(), EncodeError>;
        fn decode(insr: u16, d0: u16, d1: u16)
            -> Result<Self, DecodeError>;
    }
    ```),
    kind: image,
    caption: [The `Instruction` trait, which the macro implements for each instruction.],
  ) <fig:trait>],
))

This gave me one place to keep the instruction layout in sync. The assembler
uses the generated mnemonic and operand metadata to build instructions. The
emulator decodes into the generated `InstructionData` type and then handles
the behavior of each variant. Oak emits Ash assembly, so it reaches the same
assembler and instruction definitions through that path. The macro does not
write the emulator's execution behavior or the Oak compiler's code generation
for me, but it removes duplicated encoding tables and makes a new instruction
harder to define inconsistently across the tools.

The interesting instructions for this report are the privileged ones. `ctlr`
reads a control register and `ctlw` writes one. Control registers hold the
current privilege mode, the active page directory, the interrupt vector, and
the saved execution state for a trap. Ash begins in boot mode, uses kernel
mode after paging is enabled, and reserves user mode for less trusted code.
The emulator rejects a user-mode attempt to write a control register. Without
that check, a program could point the page-directory register at its own table
and simply give itself access to the kernel's memory.

There are also a few choices that deliberately keep Ash unlike a production
CPU. The instruction set has only a small bank of data registers, and the
emulator keeps its timer, console, and block device deliberately simple. The
timer can preempt user code, which lets the kernel schedule even when a
program never calls `yield`. Ash is a controlled environment for learning
the kernel-machine interface.

== The Ash Emulator

The emulator is the part that makes the ISA more than a list of opcodes. It
keeps a byte array for physical memory, one set of data registers, and one set
of control registers. Each step fetches an instruction at `pc`, decodes it,
performs the operation, and either advances `pc` or jumps to a new address.
Memory is stored little-endian, matching the binary produced by the assembler.
The main executable allocates memory, loads the compiled OS image, starts at
the image's entry point, and runs until the machine halts or reports an error.

The emulator includes a `debug` instruction that prints the register state,
and there is also a browser-based debugger for stepping through a loaded
image. Those tools are helpful when the kernel runs without a screen, shell,
or file system. The machine can show where execution stopped and what the
page-directory register contained, even when there is no higher-level OS
service available to print an error. At this stage the emulator is a learning
tool as much as it is the platform on which the kernel runs.

== Traps and System Calls

The trap path connects the emulator to process management, so it is worth
following one trip through it. Suppose a program executes `syscall`. The
emulator records a syscall cause, saves the old privilege mode, and records
the address after the syscall as the return point. It disables further
interrupts while entering the handler, reads the corresponding entry in the
interrupt vector, and begins executing that handler in kernel mode. Saving
the address after the instruction matters here: if the kernel returned to
the syscall instruction itself, the program would immediately ask for the
same service again.

A page fault follows the same broad route but carries different information.
The saved program counter still points at the instruction that faulted, and
an extra control register contains the address that failed translation. This
now lets the handler bring in a zero or swapped page and retry the instruction.
For a protection fault, the same address helps explain which access was
denied. The kernel's dispatcher reads the cause number and sends page faults,
protection faults, access violations, and syscalls to different functions.
An invalid user access ends that process, while a kernel fault is fatal. The
syscall handler dispatches through a table of services.

Ash's automatic trap state is intentionally small. The emulator saves the
return address and privilege information, but the kernel must preserve the
ordinary data registers, flags, and stack pointer if it wants to resume the
interrupted work. The `enter` assembly routine writes those values into the
record pointed to by `CURRENT_CTX`, then switches to a kernel stack. The
`exit` routine reloads the record and executes `iret`. This division of labor
made the boundary clearer for me: a CPU can provide a safe entry point, but
the OS still decides what constitutes a complete process context.

The order of operations is important. The handler cannot call normal Oak
functions until it has a usable kernel stack. It cannot freely use `d0` or
another general register before arranging to save the interrupted value.
After dispatch, it has to restore the page-directory register before
returning to a process whose virtual addresses depend on that directory.
These are the sorts of details that disappear behind the word "context
switch" in a diagram. Writing the entry and exit code made them concrete.

The trap path now handles system calls, faults, and timer interrupts (@fig:trap). The
scheduler can select another ready process before `exit` restores a context.
I found that change especially helpful: a context switch is largely a change
in which saved context the return path reads.

#wide[#figure(
  trap-path,
  kind: image,
  caption: [One trap, from the instruction that causes it to `iret`. The CPU saves the return state; `enter!` and `exit!` save and restore the rest through `CURRENT_CTX`.],
) <fig:trap>]

== The Oak Programming Language

Writing the kernel in raw assembly would make every page-table loop and
structure access much longer. Oak gives me a higher-level way to describe
those operations while still exposing the machine where I need it. It is a
small, statically typed systems language built for Ash. The compiler can emit
assembly for inspection or assemble it into a binary image. The kernel source
defines ordinary functions and statics, but it can also drop into inline
assembly to read or write control registers and use instructions such as
`iret` that do not fit a normal function call.

Oak's structs and unions are especially useful here. A process control block
is a struct containing an identifier, status, saved context, page-directory
address, name, and file table. A page-table entry is a bit-field
union over a 32-bit word: it has a frame base plus present, writable, and user
access bits. The language lets the kernel name those fields instead of
scattering shifts and masks through every function. That matters in low-level
code, where a one-bit mistake can turn into a very confusing fault several
instructions later.

Building a language for the kernel had a cost. Compiler and assembler work
sometimes took time that could have gone into process management. On the
other hand, the language let me describe page tables and context records in
one place and generate machine code for them without hand-writing every load
and store. It also exposed the boundary between language features and OS
mechanisms: Oak can lay out a process control block, but it cannot decide
which process should run next. That decision belongs in the kernel.

== Paging

Paging was one of the main reasons I made a custom CPU. I wanted the kernel to
build an actual table of mappings and have memory accesses obey it, rather
than only keeping a data structure that looked like a page table. Ash has 4
KiB pages. A virtual address is split into a 10-bit directory index, a 10-bit
table index, and a 12-bit offset. Each directory entry points to a page table;
each table entry points to a physical frame. The emulator performs those two
lookups whenever paging is active. The offset is carried through unchanged,
so translation replaces the page frame while preserving the position within
the page.

The kernel declares `PAGE_DIR_TABLE` as 1,024 `MemPageEntry` values (@fig:page-dir). Each entry
is a 32-bit word, so the directory occupies one 4 KiB frame. The `base` field
stores the physical frame number in the upper 20 bits; the low bits include
the present, writable, and user-accessible flags. `KERNEL_TABLES` is a pointer
rather than a fixed array because the number of tables is calculated from the
emulator's memory size at boot.

#figure(
  oak-block(oak.page-directory, size: 7pt), // one column wide
  kind: image,
  caption: [The kernel's page directory and page-entry layout in `os/os.oak`.],
) <fig:page-dir>

The kernel first asks how much physical memory the emulator provided. It uses
that size to work out how many frames exist and how many page tables would be
needed to describe them (@fig:setup). The tables are placed after the kernel image, and a
kernel page directory points to them. At boot, the kernel maps the frames used
by its image and page tables to the same numbered virtual frames. This is an
identity mapping: virtual address `0x1000`, for example, names physical
address `0x1000`. Identity mapping makes the transition from boot mode to
paged kernel mode manageable, because the code and data the kernel is already
using keep their addresses after translation is enabled.

#wide[#figure(
  oak-block(oak.page-table-setup),
  kind: image,
  caption: [Sizing the page tables and filling the directory in `setup_page_tables`. The long entry assignment is wrapped for this figure.],
) <fig:setup>]

The kernel deliberately leaves frame zero unmapped. It also distinguishes
code from writable data. The initial entries for the image are present but
not writable; the entries beginning at the data section are made writable.
The page entries for this kernel region are not user-accessible. A user-mode
program may therefore have a directory that contains kernel mappings without
being allowed to read or write those pages. These choices are simple, but
they give the page tables a real protection role instead of making every
mapping equally permissive.

The second part of setup fills the page entries themselves (@fig:identity). It starts at
frame one, sets each occupied frame's base to its own frame number, and marks
those entries present. Entries beginning at `DATA_START` become writable,
which includes the page tables placed after the image. Finally,
`NEXT_NONPRESENT_FRAME` points just past the frames already used by the image
and tables. The allocator can start there without overwriting the kernel's
boot memory.

#wide[#figure(
  page-table-structure,
  kind: image,
  caption: [The kernel directory and its identity-mapping tables, and a process directory that shares those tables and adds private user tables.],
) <fig:page-tables>]

#wide[#figure(
  oak-block(oak.identity-mapping),
  kind: image,
  caption: [The identity map, writable data range, and first free frame in `setup_page_tables`.],
) <fig:identity>]

After building the tables, `_entry` writes the physical address of the page
directory into Ash's `cdir` control register and changes the current privilege
mode from boot to kernel. That mode change turns address translation on. It
is a delicate transition: if the current code, stack, or page directory cannot
be found through the new mapping, the next instruction may fault before the
kernel has a useful way to explain what happened. The identity mapping and
early interrupt-vector setup are meant to make that step possible.

The allocator begins at the next unused identity-map entry. Once it reaches
the RAM limit, it reuses a freed frame or evicts a user page to swap.
`FRAME_INFO` records which directory and virtual address own each resident
user frame. I had expected frame allocation to be just a counter; adding
ownership and eviction showed me why an OS has to follow each page's life.

The fault handler now distinguishes a never-touched zero page from one saved
in swap. It gives the page a frame, fills or reads it, updates the entry, and
lets the instruction retry. An invalid user access ends only that process.
The identity map remains the shared, protected kernel region while each
process's directory holds its own user mappings (@fig:page-tables).

== Address Translation Example

A concrete address helps show what the two-level table is doing. Consider a
virtual address `0x00403024` (@fig:translation). Its top 10 bits select directory entry 1, its
next 10 bits select table entry 3, and its low 12 bits give an offset of
`0x024`. The directory entry gives the physical frame containing a page
table. The table entry gives the physical frame containing the data. If that
table entry points to frame `0x00009`, the final physical address is
`0x00009024`: frame base `0x00009000` plus the original offset. This is an
illustrative mapping, not an address the current kernel sets up.

#wide[#figure(
  address-and-pte,
  kind: image,
  caption: [Translating `0x00403024`: the two indices select the entries, the entry supplies the frame base, and the offset is carried through.],
) <fig:translation>]

The mapping used at boot is easier to follow. For virtual address `0x00001024`,
the directory index is zero, the table index is one, and the offset is
`0x024`. The kernel's identity entry for frame one points back to physical
frame one, so translation returns `0x00001024`. Address zero is different:
the kernel leaves the first frame non-present, so a null access cannot be
translated through the identity table. The same directory can contain both
a valid page and a missing page, depending on its table entries.

The emulator's default configuration allocates 1 GiB of physical memory.
That is 262,144 frames of 4 KiB each. Since a page table has 1,024 entries,
describing all of those frames takes 256 page-table pages, or 1 MiB of table
storage, plus the directory. The kernel places the tables after its image and
initially marks only the frames it is using as present. The numbers make the
cost of this design visible: even a simple identity map requires memory for
the tables, and each process needs its own page-directory state.

== Process Management

The other major goal of the project was to find out what a process actually
needs to exist. A process is more than a program counter. It needs a place for
its code and data, a stack, an address space, and enough saved CPU state that
the kernel can stop it and later continue from the same point. Ash's kernel
represents that state with a `Context` record containing flags, data
registers, stack and frame pointers, a program counter, the page-directory
register, and the previous privilege mode. The page-directory field is
particularly important: restoring a process without its address space could
make the same virtual address refer to some other process's memory.

A `ProcessControlBlock` adds information that is not part of the CPU context:
a process identifier, a status, the physical address of its page directory,
its name, and a file table for its open files. The status constants describe new, ready, blocked, and exited
processes. The scheduler now searches for the next ready PID in round-robin
order. I like how little policy that requires once each PCB has its status
and saved context.

At boot, `CURRENT_CTX` points to a kernel context. `start()` selects the first
ready process, and later timer or yield traps call `schedule()` again. It
changes `CURRENT_CTX` to the chosen PCB before the exit routine restores it.
The timer provides preemption even if a user program never yields voluntarily.

`create_proc` reads an embedded Ash image, copies the supervisor mappings into
a fresh page directory, maps its code and stack, and fills in its first user
context. It marks the PCB ready. The kernel also has exit, yield, read, write,
and process-related system calls. This is a simple process model, but it is a
real one: the shell and Game of Life program can run as separate user programs.
@fig:memory shows their frames, and the kernel's, over the start of a run.

Running them together made the result easier to judge than watching either
program alone. The glider gun redraws the top of the terminal while the shell
keeps its prompt and typed input below it; the animation does not erase the
command line. The Game of Life program yields after each frame, and the shell
yields while waiting for input, so each gets a turn without stopping the other.
The timer matters beyond this cooperative case because it can interrupt a user
program that does not yield. Seeing the two screen regions remain usable made
the saved contexts and scheduling policy feel like working parts of one system
rather than isolated routines.

#wide[#figure(
  memheat(path: "memtrace.json"),
  kind: image,
  caption: [Physical memory over the first 30 million instructions of a run, from
    `report/memtrace`. Each row is a 4 KiB frame, each column a window of time on a
    log axis; deeper colour means more accesses per instruction. Boot builds the
    page tables, `create_proc` copies the embedded shell and `gol` images out of
    the kernel's data, and then the two processes take turns.],
) <fig:memory>]

== A Context Switch Example

Imagine two user processes, A and B. A has its own page directory and
is executing with `d0 = 7` when it makes a system call. The machine enters
the kernel, and the trap entry saves A's registers, stack pointer, return
address, and page-directory register into A's context. The syscall handler
might mark A ready again, then ask the scheduler which process should run.
If the scheduler chooses B, it updates the current-context pointer to B's
record. The trap exit restores B's registers and page directory, then `iret`
returns to B's saved program counter. The very next instruction fetch uses
B's virtual mappings.

== The Gosper Glider Gun

I wanted a user program that would keep doing visible work while the shell
remained usable. `os/gol.oak` runs Conway's Game of Life @gardner1970life on a 64 by 32 torus.
It seeds a Gosper glider gun @gardner1971cellular, computes each generation from the eight
neighbors of every cell, and writes the board to the console. The program
yields between frames. Watching the gun emit gliders while another process
gets CPU time makes scheduling feel much less abstract to me.

The gun emits a glider every 30 generations. This is also a useful stress
case: the program writes full frames, uses its own grid and stack, and keeps
running while the timer and `yield` allow the kernel to schedule other work.

== Validation and Limits

I separated testing by layer for the same reason I separated the tools. The
assembler has a test that tries every possible 16-bit first instruction word.
For each encoding it checks that no two instructions claim the same pattern,
and that decoding and encoding agree where an instruction is valid. That is
more useful than testing only a few handwritten instructions, since an opcode
collision might not be visible until a particular register or immediate
value happens to use it. There are also tests for the register tables and
binary-format validation.

The emulator tests use short Ash programs that are assembled into memory and
then executed. They cover call and return, nested calls, counting loops,
comparisons, bit operations, and a jump and call under paging. These tests
exercise the CPU model without relying on the Oak compiler or the kernel.
The Oak compiler has its own source-level tests. Keeping the layers apart
means a failed compiler test need not imply a broken emulator, and a failed
kernel boot does not immediately implicate every instruction in the ISA.

End-to-end tests now boot user programs and exercise timer preemption, paging,
the shell, and the Gosper program. I still want tests that isolate the exact
register and page-directory values across a context switch. Those would make
a broken save or restore easier to diagnose than watching console output.

== Design Tradeoffs

The biggest design choice was building both sides of the hardware boundary.
Because I controlled the ISA and emulator, I could add the privilege modes,
control registers, and page-table format needed by the kernel. I could also
inspect every step of an interrupt without relying on a physical CPU's
startup conventions. The cost was that each OS feature depended on a new
machine feature being correct first. A bug in instruction decoding or
translation could look like a kernel bug, so the separate tests and debug
output became part of the development method.

= Future Work

The next thing I want is a stronger end-to-end test of isolation. Two user
programs could write different values to the same virtual address, alternate
through timer interrupts, and verify that each sees only its own value. The
shell and Gosper gun already give me a visible demonstration; a small,
assertive test would make failures easier to locate.

The memory system also has room to grow. Swap and lazy zero pages work, but
the eviction policy and error paths deserve more stress testing. I would like
to run more processes than fit comfortably in RAM and measure how many pages
move in and out. That would turn the page counters into evidence about how
the system behaves, rather than just values exposed by `vmstat`.

I would also like to make the memory management unit (MMU) a more explicit
part of the emulator. Ash already walks page tables and enforces permissions
on memory accesses, which is the essential MMU behavior. A separate MMU
component would make that boundary easier to inspect and test. Adding a
translation lookaside buffer (TLB) would then let me study what changes when
recent translations are cached. The interesting part would be invalidation:
switching page directories or changing a page-table entry must not leave a
stale translation that bypasses the new mapping or permissions.

Finally, the console and embedded-file interface are enough for the current
shell, but they are not a persistent file system. A more complete OS would
need a disk layout, directories, writes, and a way to recover after restart.
I now have a place to attach those services: real processes, syscalls, page
tables, and a scheduler.

= Conclusion

This project started with a question about what an operating system does
beneath the abstractions I had used before. Building Ash gave me control over
the CPU behavior that a kernel depends on, including privilege modes,
translation, and traps. Oak let me write the kernel in terms of page entries,
contexts, and process records while still using assembly where the machine
boundary demanded it.

The result is a small multiprocess system. The kernel creates user programs,
maps their memory, handles system calls and recoverable page faults, and
schedules them with a timer. Watching the Gosper gun run alongside the shell
made those mechanisms feel like an operating system rather than disconnected
exercises. I can also see its limits more clearly: the device models are
simple, the file system is only embedded data, and I still want stronger
tests of isolation and eviction. Building the whole chain gave me the
concrete understanding of OS internals that I was looking for.

#bibliography("refs.bib")
