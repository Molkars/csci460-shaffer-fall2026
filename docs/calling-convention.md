# Calling convention

This describes what the Oak compiler (`oakc`) emits. It does not use the frame
pointer at all: `$fp` is never read or written by compiled code, and every
frame slot is addressed relative to `$sp`.

## The ISA's `call` and `ret`

- `call f` pushes the return address (`$sp -= 4`, store) and jumps to `f`.
- `ret` pops the return address into the program counter.

Neither saves or restores `$fp` or any data register. The stack grows downward.
Whoever sets the initial `$sp` (for example `os/os.oak`'s `_entry`, which does
it in asm) owns that; the compiler emits no stack setup.

## Registers

- `$d0`-`$d4` are scratch. The compiler uses them freely inside every
  statement and expression, and a call clobbers all of them. Nothing is
  callee-saved and nothing is caller-saved by convention: a value that must live
  across a statement lives in a `let` slot (or a static), never in a register.
- `$d0` carries a result: every expression is computed into `$d0`, and a plain
  fn returns its value in `$d0`.
- Roughly: `$d0` is the value, `$d1` an address, `$d2` a temporary, `$d3` the
  loop counter of a struct copy and a second value for read-modify-write; do
  not rely on this split, it is an implementation detail.
- `$sp` is the only register a fn keeps balanced: on `ret` it is what it was
  before the caller pushed the arguments, plus the arguments (the caller pops
  them).
- Inline `asm { }` may use any register; it is the author's job to keep `$sp`
  balanced.

## Fn kinds

| kind | frame | `let`, params | return | called |
|---|---|---|---|---|
| plain `f fn ...` | yes, from `$sp` | yes | value in `$d0`, ends in `ret` | `f(a, b)` as a statement, or as a value if it has a return type; through a fn pointer too |
| `thin` | none | no (params are an error) | none; bare `return` is `ret`; ends in `ret` | `f()`; it takes nothing and returns nothing |
| `nude` | none | no (params are an error) | none; no `return`, no `ret` is added | cannot be called: it is an entry point or handler |

A `nude` or `thin` fn has no frame: nothing lives on the stack across
statements, and no prologue or epilogue is added. A struct temporary (a call
to a fn that returns a struct, a struct passed by value) is an error there.
Pushes balanced within one statement are allowed: call arguments and the
spilled left side of a binary operation. `_entry` cannot be `thin`.

`_entry` (the entry fn) is a plain fn with no return type: it gets a frame
and its epilogue but no `ret`, since nothing returns to it.

A plain fn may be called as a statement with any parameters; a call used as a
value needs a return type. A call statement discards `$d0`. A `nude` fn is
never called (it need not `ret`: trap handlers end in `iret`, `_entry` halts)
and a `thin` fn has no frame to receive arguments, so it takes none.

## Fn pointers and indirect calls

A type `fn(A, B) R` (`fn(A)` without a result) is a one-word address of a plain
fn (or a `thin` `fn()`) of that signature. `f` and `@f` are such a value;
statics, parameters, results, array elements and `let`s may hold one. The
call `p(a, b)` / `T[i](a)` uses the convention below unchanged, with two
differences in the caller: after the arguments are pushed, the callee value is
evaluated into `$d0` (so an expression in the callee runs after the
arguments), and `callreg $d0` replaces `call f`. `callreg` pushes the return
address exactly as `call` does. The callee cannot tell the difference.

## Plain fn calls

Caller, for `f(a, b)`:

1. evaluate each argument left to right into `$d0`, and push it as one word
   (`subimm32 $sp, 4; store32 $sp, $d0`); the last argument ends up lowest;
2. `call f`;
3. pop the arguments with `add $sp, 4*n`;
4. the result is in `$d0`.

Because arguments are pushed, the caller's own slots move relative to `$sp`
while a call is being built; the compiler tracks this (`pushed`) and adjusts
every slot address, so an argument expression may itself read locals.

Callee, prologue:

1. `subimm32 $sp, 4*frame`, where `frame` is the number of word slots the fn
   turned out to need (omitted when it needs none, e.g. a fn with no params and
   no `let`);
2. each parameter is copied from its place above the frame and the return
   address into slot `i` (slots `0..n` are the parameters in order). Slot
   addresses are `$sp + 4*slot`.

Epilogue (every `return` jumps to one shared label): `add $sp, 4*frame`, then
`ret`. The stack seen from inside the callee, low to high:

```
$sp ->  slot 0 ... slot frame-1     (parameters, then `let`s, then struct spaces)
        return address
        last argument pushed
        ...
        first argument pushed
        caller's frame
```

A `let` allocates the next slot (struct locals take one slot plus their words).
Slots are never reused or freed before the fn returns.

## Structs by value

A parameter `c: S` or a result `S` (a struct, not `ptr S`) is still passed in
words, as an address:

- **By-value parameter.** The caller copies the argument into a fresh space of
  its own frame and pushes the address of the copy as the argument. The callee
  treats `c` like a pointer local that owns that space, so writes to `c` stay in
  the copy and are not visible to the caller's original. (An argument that is
  itself a call or a literal is already a fresh struct and is not copied.)
- **Struct result.** The caller reserves space for the result in its frame and
  pushes its address as a hidden first argument, before the declared ones. The
  callee copies the `return` operand to that address and also leaves the address
  in `$d0`. `let c = f()` makes `c` own that space.
- Sizes are a whole number of words, at most 1024 bytes. Copies are inline word
  loads and stores (unrolled up to 8 words, else a loop counted in `$d3`).
- A `nude` or `thin` fn cannot take or return anything, call a fn that returns
  a struct, or pass a struct by value: each needs frame space.
- Pointers to the caller's copy (`&c` in the callee) are valid until the callee
  returns, and for the caller's call expression.

## What a `let` local is

A `let` local is one 32-bit word (a struct local also owns its words). Loading
an element by value (`let e = T[i]`) keeps only that word: it has no fields and
no address. To work on the element in place use a pointer, `let e = &T[i]`.
