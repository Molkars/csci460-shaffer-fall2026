---
theme: default
title: "Ash: A Pedagogical Assembly Language & Operating System"
info: CSCI 460 final project, Dillon Shaffer, Fall 2026
layout: cover
background: /bg.jpg
class: text-center
colorSchema: light
transition: fade
mdc: true
fonts:
  sans: IBM Plex Sans
  mono: IBM Plex Mono
  weights: '300,400,500,600'
themeConfig:
  primary: '#44594e'
---

# Ash

<div class="subtitle">A pedagogical ISA, emulator, language & operating system</div>

<div class="byline pt-10">
Dillon Shaffer · CSCI 460 · Fall 2026
</div>

<div class="abs-br m-6 text-xs opacity-85 font-mono">
github.com/Molkars/csci460-shaffer-fall2026
</div>

---

# Introduction

<div class="grid grid-cols-[3fr_2fr] gap-12">
<div>

<div class="label">Motivation</div>

- I wanted to build out a real-ish OS, particularly some of the algorithms, for my final project
- I've built lots of tokenizers, parsers, compilers, assemblers, emulators and OS abstractions
- I decided against real hardware 
  - real hardware is expensive (not free) & harder to debug
  - requires more complex understanding due to real-world constraints

<div class="takeaway">
In short: lots of low-level programming, but never a “real”&#8209;ish OS.
</div>

</div>
<div>

<div class="label">Goals</div>

<div class="goals">
  <div class="goal"><span v-click class="mark yes">✓</span>CPU privileges</div>
  <div class="goal"><span v-click class="mark yes">✓</span>Interrupts</div>
  <div class="goal"><span v-click class="mark yes">✓</span>Virtual addressing</div>
  <div class="goal"><span v-click class="mark part">✓</span>Paging <span v-after class="note">partial</span></div>
  <div class="goal"><span v-click class="mark no">✗</span>Swapping</div>
  <div class="goal"><span v-click class="mark skip">✗</span>I/O <span v-after class="note">didn’t get to it</span></div>
  <div class="goal"><span v-click class="mark skip">✗</span>File system <span v-after class="note">didn’t get to it</span></div>
</div>

</div>
</div>

---

# Background

<div class="grid grid-cols-3 gap-4">

<div class="card">
<img class="icon" src="/icons/mtmc.png" alt="" />
<b><a href="https://mtmc.cs.montana.edu/" target="_blank">Montana Mini-Computer</a></b>
An emulator designed as a teaching tool. Has a simple MISP/ARM/x86 ISA, it's
own Assembly, C-style, and Forth-style programming languages.
</div>

<div class="card">
<b>x366</b>
A simplified x86-inspired assembly for CSCI 366 for teaching students x86
assembly in the degree & particularly before CSCI 476.
</div>

<div class="card">
<img class="icon" src="/icons/styx.svg" alt="" />
<b><a href="https://github.com/styx-emulator/styx-emulator" target="_blank">Styx Emulator</a></b>
A rust-based hardware-level emulator.
</div>

<div class="card">
<b>seac</b>
A lightweight C compiler for the Little Man Stack Machine (LMSM, the previous 366 ASM) & later for the MTMC
</div>

<div class="card">
<img class="icon" src="/icons/notch.svg" alt="" />
<b><a href="https://github.com/msu/notch" target="_blank">Notch</a></b>
A scripting language & additional templating language Notch Templates
</div>

<div class="card">
<b>Bytecode Generator</b>
A JVM bytecode checker in Java for CSCI 468, still in use: a type stack with JVM casting rules checks where control flow splits and joins
</div>

<div class="card col-span-3">
<b>Research</b>
Assembly- and kernel-level program analysis, heap grooming, and data-only attacks
</div>

</div>

<div class="takeaway text-sm">
Also: <a href="https://molkars.github.io/flip-lang/" target="_blank">FLIP</a>, plus compiler backends for LLVM, QBE, the JVM, Wasm, x86 NASM and JavaScript
</div>

---

# Implementation

<div class="flow">
  <div class="col">
    <div class="node"><b><code>os.oak</code></b><span>the kernel</span></div>
    <div class="node"><b>User programs</b><span>shell, Game of Life</span></div>
  </div>
  <div class="join"></div>
  <div class="edge from-join"><span>written in</span></div>
  <div class="node"><b>Oak</b><span>a programming language</span></div>
  <div class="edge"><span>compiles to</span></div>
  <div class="node"><b>Ash</b><span>an ISA</span></div>
  <div class="edge"><span>runs on</span></div>
  <div class="node"><b>Ash emulator</b><span>a CPU for it</span></div>
</div>

---
layout: section
---

# Ash

The machine and the kernel

---

# Ash at a glance

<div class="grid grid-cols-2 gap-10">
<div>

- 32-bit data and addresses
- 16 data registers (10 used), 8 control registers
- 16-bit first word, `+N` extension words
- One declaration per instruction

<div class="takeaway text-base">
A proc macro turns each pattern into encode, decode and metadata, shared by the assembler <b>and</b> the emulator.
</div>

</div>
<div>

<div class="relative">
<div v-click.hide="1" class="regfig">

<div class="label">Registers · the 4-bit a/b/c fields</div>

<div class="grid grid-cols-2 gap-4">
<div>

| # | Data | |
|---|---|---|
| 0 | `pc` | |
| 1–5 | `d0`–`d4` | general |
| 6 | `fp` | frame |
| 7 | `sp` | stack |
| 8 | `ir` | instruction |
| 9 | `dr` | ext. words |
| 14 | `s` | scratch |
| 15 | `flags` | carry, cond |

</div>
<div>

| # | Control | |
|---|---|---|
| 0 | `cx` | trap detail |
| 1 | `cr` | trap cause |
| 2 | `cvt` | → vector table |
| 3 | `epc` | return pc |
| 4 | `cpr` | mode |
| 5 | `epr` | prev. mode |
| 6 | `cdir` | page dir |
| 7 | `cflags` | halt, no-irq |

</div>
</div>

</div>
<div v-click="1" class="absolute inset-0">

<div class="label">ash-asm/src/lib.rs</div>

```rust
instructions! {
    Ctlr(ControlRegister):
        "1000 0001 0000 cccc";
    Ctlw(ControlRegister):
        "1000 0001 0001 cccc";
    Mov32(DataRegister, DataRegister):
        "0000 0000 aaaa bbbb";
    MovImm32(DataRegister, u32):
        "0000 0011 aaaa 0000 +2";
}
```

<div class="text-xs pt-2" style="color: var(--muted)">
<code>a</code>/<code>b</code> data register · <code>c</code> control register · <code>+2</code> two extension words
</div>


</div>
</div>
</div>
</div>

---

# Permissions

<div class="grid grid-cols-2 gap-10">
<div>

<div class="label">Privilege modes</div>

| `cpr` | Mode | Paging | Control registers |
|---|---|---|---|
| `0` | boot | off | read, write |
| `1` | kernel | on | read, write |
| `2` | user | on | read only |

<div class="label pt-4">Switching to kernel mode</div>

```oak
mov $d0, 1   // ctlw writes $d0
ctlw $cpr    // from user mode: access violation
```

Page entries add per-page rules: **present**, **writable**, **user-accessible**.

</div>
<div>

<div class="label">Control registers · ctlr / ctlw</div>

| Register | Holds |
|---|---|
| `cpr` / `epr` | current / previous mode |
| `cdir` | page directory |
| `cvt` | pointer to the interrupt vector table |
| `epc` | return address |
| `cr` / `cx` | trap cause / detail |
| `cflags` | halt, disable interrupts |

</div>
</div>

<div class="takeaway">
Without the check, a user program could point <code>cdir</code> at its own table and take over the kernel.
</div>

---
class: code-sm
---

# Interrupts in the CPU

<div class="grid grid-cols-[11fr_9fr] gap-8">
<div>

<div class="label">Causes · the number goes in cr</div>

| `cr` | Cause | `cx` | `iret` goes to |
|---|---|---|---|
| `0x00` | page fault | address | the same instruction |
| `0x01` | protection fault | address | the same instruction |
| `0x08` | access violation | | the same instruction |
| `0x10` | system call | | the next instruction |
| `0x11` | timer | | the instruction it preempted |

<div class="takeaway text-base">
Faults return to the same instruction to retry it; a system call returns past it.
</div>

</div>
<div>

<div class="label">A system call · os/user.oak</div>

```oak
/// write(fd, buf, len)
sys_write asm(fd, buf, len) {
  mov $d0, 3         // the call number
  mov $d1, fd
  mov $d2, buf
  mov $d3, len
  syscall            // cr = 0x10
  mov $d1, @SYS_RET  // iret lands here
  store $d1, $d0     // the result
}
```

<div class="label pt-3">ash-emulator</div>

```rust
InstructionData::Syscall(_) =>
    self.raise_interrupt(InterruptInfo::Syscall)?,
```

<div class="text-sm pt-2" style="color: var(--muted)">
The kernel reads the call number from the saved <code>d0</code> and puts the result back there.
</div>

</div>
</div>

---
class: code-md
---

# Interrupt Handling

<div class="grid grid-cols-[2fr_3fr] gap-10">
<div>

<div class="label">In the emulator</div>

1. **Save:** `epc ← pc`, `epr ← cpr`, disable interrupts
2. **Record:** interrupt number in `cr`, interrupt data in `cx`
3. **Vector:** `pc` ← `cvt[cr]`, kernel mode
4. **Return:** `iret` restores `cpr ← epr`, re-enables interrupts, and jumps to `epc`

<div class="takeaway text-base">
A fault while interrupts are off is a machine error
</div>

</div>
<div>

<div class="label">ash-emulator/src/lib.rs</div>

````md magic-move
```rust
fn raise_interrupt(&mut self, intr: InterruptInfo) -> Result<!> {
    if self.get_cflag(DisableInterrupts) {
        return Err(anyhow!("interrupts already disabled").into());
    }
    self[EPC] = self[PC];
    self[EPR] = self[CPR];
    self.set_cflag(DisableInterrupts, true);
    self[CR] = intr.irno();
    match intr {
        PageFault { addr } | ProtectionFault { addr } =>
            self[CX] = addr,
        AccessViolation | Timer => (),
        Syscall => self[EPC] += 2,
    }
    Err(Control::Interrupt)
}
```
```rust
// in the fetch-execute loop
Err(Control::Interrupt) => {
    let irno = self[CR];
    let addr = self[CVT] + 4 * irno;
    self[PC] = self.read_word(addr)?;
    self[CPR] = 1; // kernel mode
}
```
```rust
InstructionData::Iret(_) => {
    if self[CPR] != 1 {
        self.raise_interrupt(InterruptInfo::AccessViolation)?;
    }
    self[CPR] = self[EPR];
    self.set_cflag(DisableInterrupts, false);
    return Err(Control::Jump(self[EPC]));
}
```
````

</div>
</div>

---
class: code-md
---

# Interrupts in the kernel

<div class="grid grid-cols-2 gap-10">
<div>

<div class="label">trap_handler · every vector points here</div>

1. `enter!` saves registers into `*CURRENT_CTX`
2. it switches to the **kernel stack**
3. `dispatch_interrupt()` runs the handler for `cr`
4. `exit!` restores the registers, then `iret`

<div class="takeaway text-base">
<code>trap_handler</code> is <code>"nude"</code>: no frame, no <code>ret</code>. Calling a plain fn needs a stack, so <code>enter!</code> sets one up first.
</div>

</div>
<div>

<div class="label">os/os.oak</div>

````md magic-move
```oak
INTERRUPT_TABLE static [32 usz]

_entry fn "nude" {
  ...
  const for i < 32 {
    INTERRUPT_TABLE[i] = trap_handler
  }
  asm {
    mov $d0, @INTERRUPT_TABLE
    ctlw $cvt
  }
  ...
}

trap_handler fn "nude" {
  enter!
  dispatch_interrupt()
  exit!
}
```
```oak
trap_handler fn "nude" {
  enter!
  dispatch_interrupt()
  exit!
}

dispatch_interrupt fn {
  match (asm { ctlr $cr }) {
    0 => page_fault_handler()
    1 => fault_handler()
    8 => fault_handler()
    16 => syscall_handler()
    // timer: quantum used up
    17 => schedule()
    _ => {
      debug!
      halt!
    }
  }
}
```
```oak {2}
trap_handler fn "nude" {
  enter!
  dispatch_interrupt()
  exit!
}

dispatch_interrupt fn {
  match (asm { ctlr $cr }) {
    0 => page_fault_handler()
    1 => fault_handler()
    8 => fault_handler()
    16 => syscall_handler()
    // timer: quantum used up
    17 => schedule()
    _ => {
      debug!
      halt!
    }
  }
}
```
```oak
trap_handler fn "nude" {
  asm { // enter!
    mov $s, @CURRENT_CTX
    load $s, $s
    store $s, $flags
    add $s, 4
    store $s, $d0
    ...
    ctlr $epr
    store $s, $d0
    mov $fp, @KERNEL_STACK + PAGE_SIZE
    mov $sp, $fp
    mov $s, @CURRENT_CTX
    load $s, $s
    add $s, 4
    load $d0, $s
  }
  dispatch_interrupt()
  exit!
}
```
```oak {11-12}
trap_handler fn "nude" {
  asm { // enter!
    mov $s, @CURRENT_CTX
    load $s, $s
    store $s, $flags
    add $s, 4
    store $s, $d0
    ...
    ctlr $epr
    store $s, $d0
    mov $fp, @KERNEL_STACK + PAGE_SIZE
    mov $sp, $fp
    mov $s, @CURRENT_CTX
    load $s, $s
    add $s, 4
    load $d0, $s
  }
  dispatch_interrupt()
  exit!
}
```
```oak
trap_handler fn "nude" {
  enter!
  dispatch_interrupt()
  exit!
}

dispatch_interrupt fn {
  match (asm { ctlr $cr }) {
    0 => page_fault_handler()
    1 => fault_handler()
    8 => fault_handler()
    16 => syscall_handler()
    // timer: quantum used up
    17 => schedule()
    _ => {
      debug!
      halt!
    }
  }
}
```
```oak {7}
trap_handler fn "nude" {
  enter!
  dispatch_interrupt()
  exit!
}

dispatch_interrupt fn {
  match (asm { ctlr $cr }) {
    0 => page_fault_handler()
    1 => fault_handler()
    8 => fault_handler()
    16 => syscall_handler()
    // timer: quantum used up
    17 => schedule()
    _ => {
      debug!
      halt!
    }
  }
}
```
```oak
trap_handler:
    // enter!: save context, kernel stack
    call dispatch_interrupt  // push return addr
    // exit!: restore context
    iret                     // jump to epc
dispatch_interrupt:
    ctlr $cr
    eqimm32 $d0, 0
    cjump .match1.0
    ...
    .match1.4:
    call schedule
    jump .match1.end
    ...
    .match1.end:
    ret                      // pop it
```
```oak {3,5,16}
trap_handler:
    // enter!: save context, kernel stack
    call dispatch_interrupt  // push return addr
    // exit!: restore context
    iret                     // jump to epc
dispatch_interrupt:
    ctlr $cr
    eqimm32 $d0, 0
    cjump .match1.0
    ...
    .match1.4:
    call schedule
    jump .match1.end
    ...
    .match1.end:
    ret                      // pop it
```
````

</div>
</div>

---

# Paging

<div class="grid grid-cols-2 gap-10">
<div>

<div class="label">Translating 0x00403024</div>

| Bits | Field | Value |
|---|---|---|
| 31–22 | directory index | `1` |
| 21–12 | table index | `3` |
| 11–0 | offset | `0x024` |

- Kernel: identity map, frame 0 unmapped
- User page fault → map a zeroed frame and retry; a bad address ends the process

</div>
<div>

<div class="label">Page entry · os/os.oak</div>

```oak
MemPageEntry union(u32) {
  base: 20
  padding: _
  user_accessible: 1
  writable: 1
  present: 1
}
```

</div>
</div>

---
class: code-sm
---

# Processes

<div class="grid grid-cols-2 gap-10">
<div>

- `take_frame` hands out zeroed frames from a **bump allocator** over the kernel's frame table
- <span v-click="1">`create_proc` loads a program into a new page directory with its own stack</span>
- <span v-click="2">Each process has a saved **context**: registers, `pc`, `cdir`; the **timer** interrupt calls `schedule()`</span>

</div>
<div>

<div class="label">os/os.oak</div>

````md magic-move
```oak
MAX_FRAMES const = 1024
MEMSIZE static usz
KERNEL_TABLES static ptr MemPageEntry  // one per frame
NEXT_NONPRESENT_FRAME static ptr MemPageEntry

take_frame fn() usz {
  let limit = (MEMSIZE >> 12) - 1  // last: console ports
  if limit > MAX_FRAMES {
    limit = MAX_FRAMES
  }
  let used = NEXT_NONPRESENT_FRAME - KERNEL_TABLES
  if used < limit {
    let out = NEXT_NONPRESENT_FRAME
    out.base = used
    out.writable = 1
    out.present = 1
    NEXT_NONPRESENT_FRAME += 1
    return out.base << 12
  }
  ... // or reuse a frame an exited process freed
}
```
```oak
create_proc fn(image: usz) usz {
  let pid = next_pid()
  let pcb = get_pcb(pid)

  let dir = alloc_frame()  // its page directory
  ...                      // share the kernel's entries
  for s < sections {
    ...                    // map each section's pages
  }
  map_user_page(dir, USER_STACK_TOP - PAGE_SIZE,
                take_frame(), 1)  // its stack

  pcb.status = STATUS_READY
  pcb.context.pc = entry
  pcb.context.sp = USER_STACK_TOP
  pcb.context.cdir = dir
  pcb.context.epr = 2      // iret into user mode
  return pid
}
```
```oak
schedule fn {
  let n = NEXT_PID
  for i : 1 <= n {
    let pid = CURRENT_PID + i
    if pid >= n {
      pid -= n
    }
    let pcb = get_pcb(pid)
    if pcb.status == STATUS_READY {
      CURRENT_PID = pid
      CURRENT_CTX = pcb as ptr Context
      return
    }
  }
  halt!
}
```
````

</div>
</div>

<div class="takeaway" v-click="2">
A context switch is just changing which context <code>exit!</code> restores.
</div>

---
layout: section
---

# Oak

A systems language for Ash · built with Claude

---
class: code-sm
---

# Syntax: `<name> <decl> ...`

<div class="grid grid-cols-[3fr_2fr] gap-8">
<div :class="{ 'name-only': $clicks === 1 }">

```oak {*|1,2,9,10,13|3-6|2-7|10-11,21|13|14-17|18-20|9,19|*}
PAGE_SIZE const = 0x1000
MemPageEntry union(u32) {
  base: 20
  padding: _
  writable: 1
  present: 1
}

TABLE static align(PAGE_SIZE) [1024 MemPageEntry]
halt asm { mov $d0, 1
           ctlw $cflags }

_entry fn "nude" {
  asm {
    mov $fp, @STACK + PAGE_SIZE
    mov $sp, $fp
  }
  const for i < 4 {
    TABLE[i] = {:MemPageEntry .base = i, .present = 1}
  }
  halt!
}
```

</div>
<div class="text-base syntax-points">

- <span v-click="1">Every declaration is `NAME kind …`</span>
- <span v-click="2">Line-delimited, no semicolons</span>
- <span v-click="3">`union` → bit fields, most significant first</span>
- <span v-click="4">`asm` function → a macro, used as `halt!`</span>
- <span v-click="5">`"nude"` → no prologue or epilogue</span>
- <span v-click="6">`asm { }` block → raw instructions; `@NAME` is a link-time address</span>
- <span v-click="7">`const for` → unrolled at compile time</span>
- <span v-click="8">`static` array → zeroed storage; `align(…)` sets its alignment</span>

</div>
</div>

---

# Conclusion

<div class="grid grid-cols-2 gap-10">
<div>

<div class="label">What I learned</div>

- **Interrupts:** how the CPU saves state, vectors to the kernel, and returns with `iret`
- **CPU control mechanisms:** privilege modes, control registers, and what user mode must not touch
- **Page tables:** two-level translation, per-page permissions, and page faults

</div>
<div>

<div class="label">What I didn’t get to</div>

- Swapping
- I/O
- A file system

</div>
</div>

<div class="takeaway">
I didn’t get as much done as I hoped, but I learned a lot.
</div>

---
layout: cover
background: /bg.jpg
class: text-center
---

# Thanks

<div class="byline pt-6">
github.com/Molkars/csci460-shaffer-fall2026
</div>
