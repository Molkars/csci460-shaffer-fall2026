# OS notes: processes, syscalls, console

## Build

`just os-bin` builds `os/os.bin`; `just run` runs it (1 MiB of RAM by default;
`ash-emulator --mem KiB` changes it, and it works down to about 128 KiB) (stdin is the keyboard, the
console goes to stderr, the instruction trace on stdout is dropped).

- User programs (`os/shell.oak`, `os/gol.oak`) are linked at `0x40000000` with
  `oakc --base 0x40000000 --import os/user.oak` (the syscall library).
- The kernel image embeds their ash binaries: `oakc --embed SHELL=file`
  declares `SHELL static [N u8]` (page aligned, in `.data`) and `SHELL_LEN`.
  `os/boot.oak` lists which ones the kernel starts (`create_proc(@SHELL)`).
- `oakc --import FILE` adds a file to the program's namespace (the kernel is
  `os.oak` + `boot.oak` + `core.oak`).

## Memory

- The kernel identity-maps the image, its page tables and every frame it has
  allocated (`alloc_frame` bumps and marks entries; it returns a zeroed
  physical frame and never frees). Frame 0 is unmapped, so a null access faults.
  The last frame holds the emulator's console ports.
- Each process has its own page directory: a copy of the kernel's entries with
  the user bit clear, plus user entries (user and write bits as the section's
  permissions say). Sections go at their own addresses (`USER_BASE` for programs
  built with `--base`); the stack is one page ending at `USER_STACK_TOP`
  (`0x80000000`). `create_proc(image)` reads the embedded ash binary
  (`docs/binary.md`) and maps it page by page.
- CPR 0 = paging off, 1 = kernel, 2 = user. A trap switches to 1 and keeps the
  process's `$cdir`, which still maps the kernel (supervisor only).

## Processes and scheduling

- `ProcessControlBlock` (64 bytes, 64 per frame, `PROC_DIR[pid >> 6]`, up to
  `MAX_PROCS`) starts with its saved `Context`, so a PCB pointer is a context pointer.
- `enter!` saves the registers into `CURRENT_CTX`; `exit!` restores from it and
  `iret`s. Switching process is just changing `CURRENT_CTX` between the two.
- The scheduler is round robin and preemptive. A process runs until it
  yields, exits, faults, or the timer fires (every `TIMER_QUANTUM`
  instructions of user code); `schedule()` then picks the next ready process
  and halts the machine when nothing is ready.
- Timer: the emulator counts instructions run with interrupts enabled and
  raises interrupt `0x11`. Handlers run with interrupts disabled, so the kernel
  is never preempted. `start` disables interrupts, arms the timer, and the
  first `iret` enables them.
- A page fault, protection fault or access violation from user mode
  (`$epr == 2`) kills only that process. In the kernel it is fatal (interrupts
  are disabled in handlers, so a nested fault stops the emulator).

## Paging

User pages need not all be in RAM. The disk's first `SWAP_BLOCKS` (256) blocks are
swap space, one page per block (`SWAP_USED` says which are taken); the emulator
gives `ash-emulator` a 1 MiB disk in memory when no `--disk` is passed.

- **Frame owners.** `FRAME_INFO[frame]` records which page directory and virtual
  address a user frame holds. Frames without an owner (page tables, process
  state, the kernel's own data) are never evicted.
- **Not-present entries.** A user page that is not in RAM has a page table
  entry with the present bit clear and one of two markers, keeping the user and
  write bits it will have again: `PTE_SWAPPED` (its page is in swap block
  `entry >> 12`), or `PTE_ZERO` (never touched: it reads as zeros). `.bss` pages
  start as `PTE_ZERO`, so a program can declare more memory than exists.
- **Taking a frame** (`take_frame`): the next never-used frame; else one freed by
  an exited process (`free_user_frames`); else evict. `evict_frame` sweeps the
  frames round robin (there is no accessed bit), writes the victim's page to a
  fresh swap block with `disk_write` and turns its entry into `PTE_SWAPPED`.
  Pages are always written, since there is no dirty bit either.
- **Page in** (`page_in`): on a user page fault the handler looks the page up
  and, if it is `PTE_SWAPPED` (read the block back, free it) or `PTE_ZERO`, takes a
  frame, fills it and sets the entry present. The faulting instruction then runs
  again. Any other fault still kills the process. Syscalls that touch user
  buffers (`translate_virtual_address`) page in the same way.
- **Counters.** `SYS_VMSTAT` (6) returns pages swapped out, in, and zero pages
  filled.
- Limits: the kernel manages the first 4 MiB of RAM (`MAX_FRAMES`); an exited
  process's swap blocks and page tables are not reclaimed; swap full or all
  frames kernel-owned halts the machine.

`just paging` runs `os/test/pager.oak` (96 pages, 384 KiB, in 256 KiB of RAM): it
writes every page, checks them forwards and backwards, and prints `P` (all data
intact) and `S` (the kernel swapped pages out and in).

## Syscalls

Number in `$d0`, arguments in `$d1..`, result in `$d0` (`0xFFFFFFFF` is an
error); `SYSCALL_TABLE` holds the handlers (fn pointers); unknown numbers
return the error.

| n | name | args | result |
|---|---|---|---|
| 1 | exit | | |
| 2 | yield | | |
| 3 | write | fd, buf, len | bytes written |
| 4 | open | name, len | an fd for the embedded file `name` |
| 5 | close | fd | 0 |
| 6 | vmstat | which | a paging counter (0 out, 1 in, 2 zero fills) |
| 9 | kill | pid | stops the process and frees its memory; 0, or -1 if there is no such running process |
| 10 | spawn | name, len | starts the embedded program `name` as a new process; its pid, or -1 (no such program, not a program, or no room) |
| 8 | ls | index, buf | fills the 20 bytes at `buf` with the name (16 bytes) and length (a word) of embedded file `index`; returns 0, or -1 past the last |
| 7 | ps | pid, buf | fills the 32 bytes at `buf` with the process's name and state (`running`, `ready`, `exited`, 16 bytes each); returns 0, 1, 2 for the state, -1 if no such process |
| 0x10 | read | fd, buf, len | bytes read (0 at the end, or with no input waiting) |

Buffers are user virtual addresses, translated by `translate_virtual_address(dir,
va, write)`, which requires the user bit (and write bit for `write != 0`).

## File table

Every process has its own table of `MAX_FILES` (8) file descriptors, in a frame
of its own that the PCB points to (`pcb.files`). An entry (`FileEntry`) is a `kind`, a `data`
word, a read position `pos` and a `size`. `create_proc` opens fds 0, 1 and 2 as
the console.

`read` and `write` look the fd up and call the function the kind has in
`FILE_READ` / `FILE_WRITE` (arrays of fn pointers indexed by kind), so the
syscall code never mentions a kind:

| kind | read | write |
|---|---|---|
| console | pops input bytes (none waiting: 0) | bytes to the console port |
| embedded | copies from the file's bytes, advancing `pos` | error |

An embedded file is whatever `oakc --embed NAME=file` put in the image. oakc
also builds a directory of them: `EMBED_COUNT` and `EMBED_DIR`, 32 bytes each
(name, NUL padded to 16 bytes; address; length; padding). `open` copies the name
from the user, compares it against the directory (names are at most 15 bytes) and
takes the lowest free fd from 3. A new kind needs only a `read` and a `write`
function registered in `init_syscalls`.

User programs reach all this through `os/user.oak`; A finished or killed process (`release_process`) gives back its pages and their
swap blocks, its page tables and directory and its file table, all reusable by
`take_frame`; its PCB stays so `ps` can show `exited`, until the next process
takes that pid (`next_pid`: the lowest exited one, else a new one, up to
`MAX_PROCS`). `spawn` checks the image starts with the ash magic before
`create_proc` builds the process.

The shell's `run NAME` and `kill PID` (one digit) use these. `ls` prints each embedded file's name and length; its `ps` prints one line per process (`0 SHELL running`): the name is the
`--embed` name of the program's image, found in the embed directory when the
process is created, and `running` is the process that asked, since only one
runs at a time. `shell.oak`'s `cat NAME`
opens, reads in chunks, writes to fd 1 and closes. `just os-bin` embeds
`os/files/hello.txt` as `HELLO`.

## Console

Six device ports in the last 24 bytes of RAM (the kernel's `Ports` struct, `PORTS[0].timer` and so on, in address order), handled by the emulator: a 32-bit store of
`n` to `timer` (`memsize - 12`) arms the timer (`n` instructions per tick, 0 = off); a 32-bit load at
`memsize - 8` pops an input byte (`0xFFFFFFFF` if none); an 8-bit store at
`memsize - 4` writes a console byte. `Emulator::console` / `Emulator::input`
hold them for tests. The shell reads input by polling and yielding.

## Block layer

The emulator has a disk: `Emulator::disk`, an array of 4096-byte blocks
(`ash-emulator --disk FILE` loads and saves it; a missing file is an empty disk
that is created on halt). It is driven through three more ports in the last
frame: block number at `memsize - 16`, physical address at `memsize - 20`, and a
command at `memsize - 24` (1 = read the block into memory, 2 = write memory to
the block). The copy happens at once; a load from the command port gives the
status (0 ok, 1 block past the end or no disk, 2 address outside RAM, 3 bad
command).

The kernel wraps this as `disk_read(block, frame)` and `disk_write(block,
frame)` in `os.oak`, each returning the status. `frame` is a physical kernel
frame (from `alloc_frame`): a block always moves a whole frame. Nothing above
this layer sees the ports.

## The screen

On a terminal, `ash-emulator` switches to the alternate screen (`ESC [?1049h`)
and puts the original back when the machine stops or on Ctrl-C; with the
console piped nothing is added. Console bytes are written to stderr in one piece
whenever the kernel returns to user mode, so a frame of `gol` is never split by
what you type.

The two programs share the screen with plain escape sequences, so the terminal
should be at least about 40 rows tall:
- `gol` draws its 64x32 grid at rows 1 to 32 between `ESC 7` and `ESC 8` (save and
  restore the cursor) after moving to the top left, so the cursor stays where the
  shell left it.
- The shell begins with `ESC [34;r` (scrolling region from row 34 down) and
  `ESC [34;1H`, so its prompt, output and the line being typed live below `gol`
  and scroll only there.

## Tests

`oakc/tests/os.rs` builds the kernel with throwaway programs (`os/test/`) and
runs it: A and B interleave through yield, C faults and only C dies; the shell
echoes, `cat`s an embedded file and exits; `gol` (a Gosper glider gun on a 64x32 torus) prints frames checked against a Rust reference; a process that
never yields is preempted by the timer; a program bigger than RAM is swapped out and back in (and, with room, never
swapped); the block layer writes a block, reads
it back and refuses a block past the end.

## Open points

- DN-9: implicit int-to-pointer is a warning, not an error; `os.oak` relies on it.
- The timer is a port, not a control register; the quantum is a kernel constant.
- Console and input are polled ports, not interrupts.
