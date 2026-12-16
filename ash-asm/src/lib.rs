use std::slice::Iter;

use ash_util::{Enum, Error};

pub mod assembler;
pub mod binary;
pub mod lang;

pub use crate::DataRegister::*;

/// Define a register enum together with its register list, so the list can
/// never drift from the variants.
///
/// Besides the enum this generates, on `$name`:
/// * `ALL`: every register, in declaration order
/// * `TABLE`: `(name, discriminant)` for every register, in the same order
/// * `name()` / `value()`: one register's name (as written) and discriminant
/// * `doc()`: the variant's doc comment, one line per `///` line
/// * `from_name()`: case-insensitive lookup, `"fp"` -> `FP`
/// * `iterator()`: iterate over `ALL`
/// * `TryFrom<u16>`: the register with a given discriminant
macro_rules! registers {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[doc = $doc:literal])* $var:ident $(= $val:expr)? ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $( $(#[doc = $doc])* $var $(= $val)? ),*
        }

        impl $name {
            /// every register, in declaration order
            pub const ALL: &'static [$name] = &[$($name::$var),*];

            /// `(name, discriminant)` of every register, in declaration order
            pub const TABLE: &'static [(&'static str, u16)] =
                &[$((stringify!($var), $name::$var as u16)),*];

            pub fn iterator() -> Iter<'static, $name> {
                Self::ALL.iter()
            }

            /// the register's name as written in the enum, e.g. `"FP"`
            pub fn name(self) -> &'static str {
                match self { $($name::$var => stringify!($var)),* }
            }

            pub fn value(self) -> u16 {
                self as u16
            }

            /// the register's doc comment as written, each `///` line followed
            /// by a newline (lines keep their leading space)
            pub fn doc(self) -> &'static str {
                match self { $($name::$var => concat!($($doc, "\n",)*)),* }
            }

            /// look a register up by name, ignoring case
            pub fn from_name(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|r| r.name().eq_ignore_ascii_case(name))
            }
        }

        impl TryFrom<u16> for $name {
            type Error = u16;

            fn try_from(value: u16) -> Result<Self, Self::Error> {
                Self::ALL.iter().copied().find(|r| r.value() == value).ok_or(value)
            }
        }
    };
}

registers! {
#[derive(Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataRegister {
    /// the program counter: the address of the next instruction
    PC = 0,
    /// general purpose. oakc uses it for values and results (a fn's return value)
    D0 = 1,
    /// general purpose. oakc uses it for addresses
    D1 = 2,
    /// general purpose. oakc uses it for a left operand or a pointer
    D2 = 3,
    /// general purpose. oakc uses it for a pending store value
    D3 = 4,
    /// general purpose. oakc uses it for index arithmetic and union packing
    D4 = 5,
    /// the frame pointer: the base of the current fn's stack frame
    FP = 6,
    /// the stack pointer
    SP = 7,
    /// the instruction register: the CPU loads the current instruction's
    /// first half-word here
    IR = 8,
    /// the data register: the CPU loads the current instruction's two
    /// operand half-words here
    DR = 9,
    /// a spare register that compiled code never touches, so asm can use it
    /// without saving it first (the kernel's trap entry uses it to save the
    /// other registers)
    S = 14,
    /// the status flags, set by arithmetic and comparisons: bit 0 is the
    /// carry flag, bit 1 the condition flag that `cjump` tests
    FLAGS = 15,
}
}

#[derive(Debug, Clone, Copy)]
pub enum FlagBit {
    CarryFlag = 0b0000_0000_0000_0001,
    CondFlag = 0b0000_0000_0000_0010,
}

registers! {
#[derive(Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlRegister {
    /// general purpose control-data register. See [Self::CR]
    CX,

    /// the current interrupt number
    ///
    /// When an interrupt is raised, the CPU looks at `CVT + 4 * irno`
    /// to find the address of the interrupt handler registered by the
    /// executing program. Depending on the interrupt, the [Self::CX] register
    /// will contain extra information about the current interrupt.
    ///
    /// ## Paging
    /// If a present-fault interrupt is raised, the [Self::CX] register
    /// will contain the address that is being translated.
    CR,

    /// the physical address of the interrupt handler table
    ///
    /// Each entry in the table is another single-word physical address
    /// that points to some executable code for handling the interrupt.
    CVT,

    /// holds the previous program counter
    EPC,

    /// the current privilege mode of the CPU: boot, kernel, user
    CPR,
    /// the previous privilege mode of the CPU
    EPR,

    /// the physical address of the page-directory table
    CDIR,

    /// CPU control flags: bit 0 halts the CPU when set, bit 1 disables
    /// interrupts
    CFLAGS,
}
}

#[derive(Debug, Clone, Copy)]
pub enum CFlagBit {
    Halt = 0b0000_0000_0000_0001,
    DisableInterrupts = 0b0000_0000_0000_0010,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperandType {
    /// a or b
    Register,
    /// c
    ControlRegister,
    /// i
    Immediate,
    /// v
    Address,
}

pub trait Instruction: Sized {
    /// static description of this instruction: name, mnemonic, desc, mask, operands...
    const INFO: InstructionInfo;

    #[inline]
    fn matches(insr: u16) -> bool {
        (insr & Self::INFO.mask) == Self::INFO.value
    }

    /// length in 16-bit words
    fn size(&self) -> u32;

    fn encode(&self, bytes: &mut Vec<u8>) -> Result<(), EncodeError>;
    fn decode(insr: u16, d0: u16, d1: u16) -> Result<Self, DecodeError>;
}

#[derive(Clone, Debug, Error)]
#[error("unable to encode instruction")]
pub enum EncodeError {}

/// static description of one instruction, see [`INSTRUCTIONS`]
#[derive(Clone, Copy, Debug)]
pub struct InstructionInfo {
    pub name: &'static str,
    pub mnemonic: &'static str,
    pub desc: &'static str,
    pub mask: u16,
    /// `insr & mask == value` for this instruction
    pub value: u16,
    pub operands: &'static [OperandType],
    pub decode: fn(u16, u16, u16) -> Result<instructions::InstructionData, DecodeError>,
    /// build the instruction from assembler operands, one per entry of `operands`
    pub build: fn(&[Operand]) -> Result<instructions::InstructionData, BuildError>,
}

/// an operand as written in assembly
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Reg(DataRegister),
    Ctl(ControlRegister),
    Int(i128),
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum BuildError {
    #[error("operand {} is not a valid register", .0 + 1)]
    BadRegister(usize),
    #[error("operand {} must be {:?}", .0 + 1, .1)]
    Expected(usize, OperandType),
    #[error("operand {} value {} is out of range", .0 + 1, .1)]
    OutOfRange(usize, i128),
}

/// the integer in `op`, which must lie in `lo..=hi`; used by generated `build` code
#[doc(hidden)]
pub fn operand_int(n: usize, op: Operand, lo: i128, hi: i128) -> Result<i128, BuildError> {
    match op {
        Operand::Int(v) if (lo..=hi).contains(&v) => Ok(v),
        Operand::Int(v) => Err(BuildError::OutOfRange(n, v)),
        Operand::Reg(_) | Operand::Ctl(_) => Err(BuildError::Expected(n, OperandType::Immediate)),
    }
}

pub use instructions::INSTRUCTIONS;

/// every instruction in the language, and the [`instructions::InstructionData`] enum over them
pub mod instructions {
    use crate::*;
    use ash_asm_macros::instructions;

    instructions! {
        /// syscall, d0 is the call-no and d1-d3 are args
        Syscall: "1000 0000 0000 0000";
        /// debug the state of the machine
        Debug  : "1000 0000 0000 0001";
        /// do-nothing for a cycle
        Nop : "1000 0000 0000 0010";
        /// read the control register `src` into `d0`
        Ctlr(ControlRegister): "1000 0001 0000 cccc";
        /// write the control register `dst` with the value of `d0`
        Ctlw(ControlRegister): "1000 0001 0001 cccc";
        /// return from an interrupt handler, restoring the previous pc and privilege mode
        Iret: "1000 0001 1111 1111";

        /// mov data from `dst` to `src`
        Mov32(DataRegister, DataRegister): "0000 0000 aaaa bbbb";
        /// load data from \[`src`\] into `dst`
        Load32(DataRegister, DataRegister): "0000 0001 aaaa bbbb";
        /// store data from `src` into \[`dst`\]
        Store32(DataRegister, DataRegister): "0000 0010 aaaa bbbb";
        /// store the immediate `imm` into `dst`
        MovImm32(DataRegister, u32): "0000 0011 aaaa 0000 +2";
        /// load the byte at \[`src`\] into `dst`, zero extended
        Load8(DataRegister, DataRegister): "0000 0100 aaaa bbbb";
        /// load the halfword at \[`src`\] into `dst`, zero extended
        Load16(DataRegister, DataRegister): "0000 0101 aaaa bbbb";
        /// store the low byte of `src` into \[`dst`\]
        Store8(DataRegister, DataRegister): "0000 0110 aaaa bbbb";
        /// store the low halfword of `src` into \[`dst`\]
        Store16(DataRegister, DataRegister): "0000 0111 aaaa bbbb";

        /// Add `src` into the register `dst`
        Add32(DataRegister, DataRegister): "0001 0000 aaaa bbbb";
        /// Sub `src` from the register `dst`
        Sub32(DataRegister, DataRegister): "0001 0001 aaaa bbbb";

        /// `dst &= src`
        And32(DataRegister, DataRegister): "0001 0010 aaaa bbbb";
        /// `dst |= src`
        Or32(DataRegister, DataRegister): "0001 0011 aaaa bbbb";

        /// compare ra < rb
        Lt32(DataRegister, DataRegister): "0001 0100 aaaa bbbb";
        /// compare ra <= rb
        Le32(DataRegister, DataRegister): "0001 0101 aaaa bbbb";
        /// compare ra != rb
        Ne32(DataRegister, DataRegister): "0001 0110 aaaa bbbb";
        /// compare ra == rb
        Eq32(DataRegister, DataRegister): "0001 0111 aaaa bbbb";
        /// compare ra != 0
        Nz(DataRegister): "0001 1000 0000 aaaa";
        /// compare ra == 0
        Z(DataRegister): "0001 1000 0001 aaaa";

        /// `dst ^= src`
        Xor32(DataRegister, DataRegister): "0001 1001 aaaa bbbb";
        /// `dst <<= src` (logical; only the low 5 bits of `src` are used)
        Shl32(DataRegister, DataRegister): "0001 1010 aaaa bbbb";
        /// `dst >>= src` (logical; only the low 5 bits of `src` are used)
        Shr32(DataRegister, DataRegister): "0001 1011 aaaa bbbb";

        /// add a 6-bit immediate value to `dst`
        AddImm6(DataRegister, u16): "0010 00aa aaii iiii";
        /// sub a 6-bit immediate value from `dst`
        SubImm6(DataRegister, u16): "0010 01aa aaii iiii";

        /// add a 32-bit immediate value to `dst`
        AddImm32(DataRegister, u32): "0011 0000 0000 aaaa +2";
        /// sub a 32-bit immediate value from `dst`
        SubImm32(DataRegister, u32): "0011 0000 0001 aaaa +2";

        /// compare ra < a 32-bit immediate
        LtImm32(DataRegister, u32): "0011 0000 0100 aaaa +2";
        /// compare ra <= a 32-bit immediate
        LeImm32(DataRegister, u32): "0011 0000 0101 aaaa +2";
        /// compare ra != a 32-bit immediate
        NeImm32(DataRegister, u32): "0011 0000 0110 aaaa +2";
        /// compare ra == a 32-bit immediate
        EqImm32(DataRegister, u32): "0011 0000 0111 aaaa +2";


        /// `dst &= imm`, a 32-bit immediate
        AndImm32(DataRegister, u32): "0011 0000 1000 aaaa +2";
        /// `dst |= imm`, a 32-bit immediate
        OrImm32(DataRegister, u32): "0011 0000 1001 aaaa +2";
        /// `dst ^= imm`, a 32-bit immediate
        XorImm32(DataRegister, u32): "0011 0000 1010 aaaa +2";

        /// `dst <<= imm` (logical), a 5-bit shift amount
        ShlImm(DataRegister, u16): "0101 aaaa 000i iiii";
        /// `dst >>= imm` (logical), a 5-bit shift amount
        ShrImm(DataRegister, u16): "0101 aaaa 001i iiii";

        /// jump to a relative address. `imm` has a signed interpretation and is multiplied
        /// by 2.
        JumpShort(u8): "0100 0000 iiii iiii";
        /// jump to the absolute byte address `imm`
        Jump(u32): "0100 0001 0000 0000 +2";
        /// jump to a relative address if the cond flag is set. `imm` has a signed
        /// interpretation and is multiplied
        /// by 2.
        CJumpShort(u8): "0100 0010 iiii iiii";
        /// jump to the absolute byte address `imm` if the cond flag is set
        CJump(u32): "0100 0011 0000 0000 +2";

        /// push the address of the next instruction onto the stack, then jump to the absolute
        /// address `imm`. Only `sp` and `pc` change.
        Call(u32): "0100 0100 0000 0000 +2";
        /// push the address of the next instruction onto the stack, then jump to the address in
        /// `src`. Only `sp` and `pc` change.
        CallReg(DataRegister): "0100 0101 0000 aaaa";
        /// pop the return address off the stack into `pc`. Only `sp` and `pc` change.
        Ret: "0100 0110 0000 0000";
    }
}

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("unknown instruction: {0:016b}")]
    UnknownInstruction(u16),
    #[error("unknown register {1:016b} in {0:016b}")]
    UnknownRegister(u16, u16),
}
