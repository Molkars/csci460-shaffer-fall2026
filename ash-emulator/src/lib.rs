pub mod debugger;
pub mod server;
pub mod srcmap;

use std::ops::{Index, IndexMut};

use ash_asm::{
    CFlagBit::{self, DisableInterrupts},
    ControlRegister::{self, CDIR, CFLAGS, CPR, CR, CVT, CX, EPC, EPR},
    DataRegister::{self, D0, DR, FLAGS, IR, PC, SP},
    FlagBit,
    instructions::*,
};
use ash_util::{Context, EnumMap, Error, anyhow, bail};
use byteorder::{ByteOrder, LittleEndian};

/// Two memory-mapped console ports sit in the last two words of RAM (physical
/// addresses `memsize - 8` and `memsize - 4`): a 32-bit load from the first pops
/// one byte of `input` (`0xFFFF_FFFF` when there is none); an 8-bit store to the
/// second appends a byte to `console` (a front end shows it).
pub const INPUT_PORT_OFFSET: u32 = 8;
pub const CONSOLE_PORT_OFFSET: u32 = 4;
/// a 32-bit store of `n` to the third port (`memsize - 12`) arms the timer: every
/// `n` instructions run with interrupts enabled raise [`InterruptInfo::Timer`]
/// (`0` disarms it). Interrupts are disabled inside a handler, so a handler is
/// never preempted.
pub const TIMER_PORT_OFFSET: u32 = 12;

/// The block device, three more ports below those. A disk is `disk`, an array of
/// [`BLOCK_SIZE`] byte blocks. Store the block number to `memsize - 16` and a
/// physical memory address to `memsize - 20` (32-bit stores), then a command to
/// `memsize - 24`: [`DISK_READ`] copies the block to memory, [`DISK_WRITE`]
/// copies memory to the block. The copy happens at once. A load from the command
/// port returns the status of the last command: [`DISK_OK`] or an error code.
pub const DISK_BLOCK_PORT_OFFSET: u32 = 16;
pub const DISK_ADDR_PORT_OFFSET: u32 = 20;
pub const DISK_CMD_PORT_OFFSET: u32 = 24;
pub const BLOCK_SIZE: u32 = 4096;
pub const DISK_READ: u32 = 1;
pub const DISK_WRITE: u32 = 2;
pub const DISK_OK: u32 = 0;
/// the block is past the end of the disk (or there is no disk)
pub const DISK_BAD_BLOCK: u32 = 1;
/// the memory address is not inside RAM
pub const DISK_BAD_ADDR: u32 = 2;
pub const DISK_BAD_COMMAND: u32 = 3;

pub struct Emulator {
    /// the disk contents; its length is a multiple of [`BLOCK_SIZE`]
    pub disk: Vec<u8>,
    disk_block: u32,
    disk_addr: u32,
    disk_status: u32,
    /// instructions between timer interrupts, 0 when off
    pub timer_interval: u32,
    /// instructions run since the last timer interrupt
    pub timer_count: u32,
    /// bytes written to the console port
    pub console: Vec<u8>,
    /// bytes waiting to be read from the input port
    pub input: std::collections::VecDeque<u8>,
    pub memory: Vec<u8>,
    pub registers: EnumMap<DataRegister, u32>,
    pub control: EnumMap<ControlRegister, u32>,
}

#[derive(Error, Debug)]
pub enum Control {
    #[error("machine halted")]
    Halt,
    #[error("interrupt raised")]
    Interrupt,
    #[error(transparent)]
    Failure(#[from] anyhow::Error),
    #[error("jump to address")]
    Jump(u32),
}

#[derive(Debug)]
pub enum InterruptInfo {
    /// no valid mapping (page or table not present)
    PageFault {
        addr: u32,
    },
    /// privileged operation attempted from user mode
    AccessViolation,
    /// mapped, but this access isn't allowed (R/W/X, W^X, user bit)
    ProtectionFault {
        addr: u32,
    },
    Syscall,
    /// the timer expired; the interrupted instruction has not run
    Timer,
}

impl InterruptInfo {
    pub fn irno(&self) -> u32 {
        match self {
            InterruptInfo::PageFault { .. } => 0,
            InterruptInfo::ProtectionFault { .. } => 1,
            InterruptInfo::AccessViolation => 0x08,
            InterruptInfo::Syscall => 0x10,
            InterruptInfo::Timer => 0x11,
        }
    }
}

pub type Result<T> = std::result::Result<T, Control>;

#[derive(Clone, Copy)]
pub enum Access {
    Read,
    Write,
}

#[derive(Error, Debug)]
pub enum TranslateError {
    #[error("translation fault: {0:?}")]
    Fault(InterruptInfo),
    #[error(transparent)]
    Machine(#[from] anyhow::Error),
}

#[repr(u32)]
pub enum PageBits {
    PresentBit = 0b00001,
    WriteBit = 0b00010,
    UserAccBit = 0b00100,
    // AccessedBit = 0b01000,
    // DirtyBit = 0b10000,
    Top20 = 0b1111_1111_1111_1111_1111_0000_0000_0000,
}

impl Emulator {
    pub fn new(memsize: usize) -> Result<Self> {
        if !memsize.is_multiple_of(4) {
            Err(anyhow!("memory must be 4-byte aligned"))?;
        }
        if memsize >= u32::MAX as usize {
            Err(anyhow!("memory must be <= 32 bits: {:04X}", memsize))?;
        }

        let memory = vec![0u8; memsize];
        let registers = EnumMap::default();
        let control = EnumMap::default();

        let mut emu = Self {
            disk: Vec::new(),
            disk_block: 0,
            disk_addr: 0,
            disk_status: DISK_OK,
            timer_interval: 0,
            timer_count: 0,
            console: Vec::new(),
            input: Default::default(),
            memory,
            registers,
            control,
        };
        emu.write_word(0, memsize as u32)?;

        Ok(emu)
    }

    /// the physical address of a console port, `offset` bytes below the end of RAM
    fn port(&self, offset: u32) -> u32 {
        (self.memory.len() as u32).wrapping_sub(offset)
    }

    pub fn check_bounds(&self, addr: u32, size: u32) -> anyhow::Result<()> {
        if addr
            .checked_add(size)
            .is_none_or(|end| end as usize > self.memory.len())
        {
            bail!("memory write out of bounds");
        }
        Ok(())
    }

    pub fn read_half(&self, addr: u32) -> anyhow::Result<u16> {
        self.check_bounds(addr, 2)?;
        let value = LittleEndian::read_u16(&self.memory[addr as usize..]);
        Ok(value)
    }

    pub fn read_byte(&self, addr: u32) -> anyhow::Result<u8> {
        self.check_bounds(addr, 1)?;
        Ok(self.memory[addr as usize])
    }

    pub fn write_byte(&mut self, addr: u32, byte: u8) -> anyhow::Result<()> {
        self.check_bounds(addr, 1)?;
        self.memory[addr as usize] = byte;
        Ok(())
    }

    pub fn write_half(&mut self, addr: u32, half: u16) -> anyhow::Result<()> {
        self.check_bounds(addr, 2)?;
        LittleEndian::write_u16(&mut self.memory[addr as usize..], half);
        Ok(())
    }

    pub fn read_word(&self, addr: u32) -> anyhow::Result<u32> {
        self.check_bounds(addr, 4)?;
        let value = LittleEndian::read_u32(&self.memory[addr as usize..]);
        Ok(value)
    }

    pub fn write_word(&mut self, addr: u32, word: u32) -> anyhow::Result<()> {
        self.check_bounds(addr, 4)?;
        LittleEndian::write_u32(&mut self.memory[addr as usize..], word);
        Ok(())
    }

    pub fn load(&mut self) -> Result<()> {
        let pc = self[PC];
        if !pc.is_multiple_of(2) {
            return Err(anyhow!("pc misalignment").into());
        }
        let addr = self.translate(pc, Access::Read)?;
        self[IR] = self.read_half(addr)? as u32;
        // the next two halfwords, each translated on its own: an instruction can
        // straddle two pages, and consecutive virtual pages are not necessarily
        // consecutive in memory
        let half = |emu: &Self, at: u32| {
            emu.try_translate(at, Access::Read)
                .ok()
                .and_then(|addr| emu.read_half(addr).ok())
                .unwrap_or(0) as u32
        };
        self[DR] = half(self, pc + 2) | (half(self, pc + 4) << 16);

        Ok(())
    }

    pub fn execute(&mut self) -> Result<InstructionData> {
        let insr = self[IR] as u16;
        let d0 = (self[DR] & 0xFFFF) as u16;
        let d1 = (self[DR] >> 16) as u16;
        let insr = InstructionData::decode(insr, d0, d1)
            .with_context(|| format!("unable to decode instruction at {}", self[PC]))?;
        println!("{:04x}: {insr:?}", self[PC]);

        // cause a fault here if the lookahead in load would fail
        if insr.size() > 1 {
            self.translate(self[PC] + 2, Access::Read)?;
        }
        if insr.size() > 2 {
            self.translate(self[PC] + 4, Access::Read)?;
        }

        self.execute_instruction(insr)?;
        Ok(insr)
    }

    pub fn raise_interrupt(&mut self, intr: InterruptInfo) -> Result<!> {
        if self.get_cflag(DisableInterrupts) {
            return Err(anyhow!("interrupts already disabled").into());
        }
        self[EPC] = self[PC];
        self[EPR] = self[CPR];
        self.set_cflag(DisableInterrupts, true);
        self[CR] = intr.irno();
        match intr {
            InterruptInfo::PageFault { addr } | InterruptInfo::ProtectionFault { addr } => {
                self[CX] = addr
            }
            InterruptInfo::AccessViolation | InterruptInfo::Timer => (),
            InterruptInfo::Syscall => {
                self[EPC] += 2;
            }
        }
        Err(Control::Interrupt)
    }

    pub fn try_translate(
        &self,
        addr: u32,
        acc: Access,
    ) -> std::result::Result<u32, TranslateError> {
        use TranslateError::Fault;
        let not_present = || Fault(InterruptInfo::PageFault { addr });
        let denied = || Fault(InterruptInfo::ProtectionFault { addr });

        let cpr = self[CPR];
        let bit = |entry: u32, b: PageBits| entry & b as u32 != 0;
        let user_ok = |entry: u32| cpr != 2 || bit(entry, PageBits::UserAccBit);

        match cpr {
            0 => Ok(addr),
            1 | 2 => {
                let i1 = addr >> 22;
                let i2 = (addr >> 12) & 0b0011_1111_1111;
                let offset = addr & 0b1111_1111_1111;

                let page_dir = self[CDIR];
                if !page_dir.is_multiple_of(4) {
                    return Err(anyhow!("page dir misaligned").into());
                }

                let dir_entry_addr = page_dir
                    .checked_add(4 * i1)
                    .context("page dir entry address overflow")?;
                let dir_entry = self.read_word(dir_entry_addr)?;
                if !bit(dir_entry, PageBits::PresentBit) {
                    return Err(not_present());
                }
                if !user_ok(dir_entry) {
                    return Err(denied());
                }

                let table = dir_entry & PageBits::Top20 as u32;
                let page_entry = self.read_word(table | (4 * i2))?;
                if !bit(page_entry, PageBits::PresentBit) {
                    return Err(not_present());
                }
                if !user_ok(page_entry) {
                    return Err(denied());
                }
                let allowed = match acc {
                    Access::Read => true,
                    Access::Write => bit(page_entry, PageBits::WriteBit),
                };
                if !allowed {
                    return Err(denied());
                }

                Ok((page_entry & PageBits::Top20 as u32) | offset)
            }
            mode => Err(anyhow!("invalid privilege mode {mode}").into()),
        }
    }

    pub fn translate(&mut self, addr: u32, acc: Access) -> Result<u32> {
        match self.try_translate(addr, acc) {
            Ok(phys) => Ok(phys),
            Err(TranslateError::Fault(info)) => self.raise_interrupt(info)?,
            Err(TranslateError::Machine(e)) => Err(e.into()),
        }
    }

    pub fn execute_instruction(&mut self, insn: InstructionData) -> Result<()> {
        match insn {
            InstructionData::Syscall(_) => self.syscall()?,
            InstructionData::Debug(_) => self.debug(),
            InstructionData::Nop(_) => (),
            InstructionData::Ctlr(Ctlr(ctl)) => self[D0] = self[ctl],
            InstructionData::Ctlw(Ctlw(ctl)) => {
                if self[CPR] <= 1 {
                    self[ctl] = self[D0];
                    if matches!(ctl, CFLAGS) && self.get_cflag(CFlagBit::Halt) {
                        return Err(Control::Halt);
                    }
                } else {
                    self.raise_interrupt(InterruptInfo::AccessViolation)?;
                }
            }
            InstructionData::Mov32(Mov32(dst, src)) => self[dst] = self[src],
            InstructionData::Load32(Load32(dst, src)) => {
                let addr = self.translate(self[src], Access::Read)?;
                self[dst] = if addr == self.port(INPUT_PORT_OFFSET) {
                    self.input.pop_front().map_or(u32::MAX, u32::from)
                } else if addr == self.port(DISK_CMD_PORT_OFFSET) {
                    self.disk_status
                } else {
                    self.read_word(addr)?
                };
            }
            InstructionData::Store32(Store32(dst, src)) => {
                let addr = self.translate(self[dst], Access::Write)?;
                if !self.port_store(addr, self[src]) {
                    self.write_word(addr, self[src])?;
                }
            }
            InstructionData::MovImm32(MovImm32(dst, val)) => {
                self[dst] = val;
            }
            InstructionData::Load8(Load8(dst, src)) => {
                let addr = self.translate(self[src], Access::Read)?;
                self[dst] = self.read_byte(addr)? as u32;
            }
            InstructionData::Load16(Load16(dst, src)) => {
                let addr = self.translate(self[src], Access::Read)?;
                self[dst] = self.read_half(addr)? as u32;
            }
            InstructionData::Store8(Store8(dst, src)) => {
                let addr = self.translate(self[dst], Access::Write)?;
                if addr == self.port(CONSOLE_PORT_OFFSET) {
                    let byte = self[src] as u8;
                    self.console.push(byte);
                } else {
                    self.write_byte(addr, self[src] as u8)?;
                }
            }
            InstructionData::Store16(Store16(dst, src)) => {
                let addr = self.translate(self[dst], Access::Write)?;
                self.write_half(addr, self[src] as u16)?;
            }
            InstructionData::And32(And32(dst, src)) => self[dst] &= self[src],
            InstructionData::Or32(Or32(dst, src)) => self[dst] |= self[src],
            InstructionData::Xor32(Xor32(dst, src)) => self[dst] ^= self[src],
            InstructionData::Shl32(Shl32(dst, src)) => {
                self[dst] = self[dst].wrapping_shl(self[src])
            }
            InstructionData::Shr32(Shr32(dst, src)) => {
                self[dst] = self[dst].wrapping_shr(self[src])
            }
            InstructionData::AndImm32(AndImm32(dst, imm)) => self[dst] &= imm,
            InstructionData::OrImm32(OrImm32(dst, imm)) => self[dst] |= imm,
            InstructionData::XorImm32(XorImm32(dst, imm)) => self[dst] ^= imm,
            InstructionData::ShlImm(ShlImm(dst, imm)) => {
                self[dst] = self[dst].wrapping_shl(imm as u32)
            }
            InstructionData::ShrImm(ShrImm(dst, imm)) => {
                self[dst] = self[dst].wrapping_shr(imm as u32)
            }
            InstructionData::Add32(Add32(dst, src)) => {
                let (value, carry) = self[dst].overflowing_add(self[src]);
                self.set_flag(FlagBit::CarryFlag, carry);
                self[dst] = value;
            }
            InstructionData::Sub32(Sub32(dst, src)) => {
                let (value, carry) = self[dst].overflowing_sub(self[src]);
                self.set_flag(FlagBit::CarryFlag, carry);
                self[dst] = value;
            }
            InstructionData::AddImm6(AddImm6(dst, imm)) => {
                let (value, carry) = self[dst].overflowing_add(imm as u32);
                self.set_flag(FlagBit::CarryFlag, carry);
                self[dst] = value;
            }
            InstructionData::SubImm6(SubImm6(dst, imm)) => {
                let (value, carry) = self[dst].overflowing_sub(imm as u32);
                self.set_flag(FlagBit::CarryFlag, carry);
                self[dst] = value;
            }
            InstructionData::AddImm32(AddImm32(dst, imm)) => {
                let (value, carry) = self[dst].overflowing_add(imm);
                self.set_flag(FlagBit::CarryFlag, carry);
                self[dst] = value;
            }
            InstructionData::SubImm32(SubImm32(dst, imm)) => {
                let (value, carry) = self[dst].overflowing_sub(imm);
                self.set_flag(FlagBit::CarryFlag, carry);
                self[dst] = value;
            }
            InstructionData::Iret(_) => {
                if self[CPR] != 1 {
                    self.raise_interrupt(InterruptInfo::AccessViolation)?;
                }
                self[CPR] = self[EPR];
                self.set_cflag(DisableInterrupts, false);
                return Err(Control::Jump(self[EPC]));
            }
            InstructionData::Lt32(Lt32(ra, rb)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] < self[rb]);
            }
            InstructionData::Le32(Le32(ra, rb)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] <= self[rb]);
            }
            InstructionData::Ne32(Ne32(ra, rb)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] != self[rb]);
            }
            InstructionData::Eq32(Eq32(ra, rb)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] == self[rb]);
            }
            InstructionData::Nz(Nz(ra)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] != 0);
            }
            InstructionData::Z(Z(ra)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] == 0);
            }
            InstructionData::LtImm32(LtImm32(ra, imm)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] < imm);
            }
            InstructionData::LeImm32(LeImm32(ra, imm)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] <= imm);
            }
            InstructionData::NeImm32(NeImm32(ra, imm)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] != imm);
            }
            InstructionData::EqImm32(EqImm32(ra, imm)) => {
                self.set_flag(FlagBit::CondFlag, self[ra] == imm);
            }
            InstructionData::JumpShort(JumpShort(offset)) => {
                let target = self[PC].wrapping_add(((offset as i8 as i32) * 2) as u32);
                return Err(Control::Jump(target));
            }
            InstructionData::Jump(Jump(target)) => return Err(Control::Jump(target)),
            InstructionData::CJumpShort(CJumpShort(offset)) => {
                if self.get_flag(FlagBit::CondFlag) {
                    let target = self[PC].wrapping_add(((offset as i8 as i32) * 2) as u32);
                    return Err(Control::Jump(target));
                }
            }
            InstructionData::CJump(CJump(target)) => {
                if self.get_flag(FlagBit::CondFlag) {
                    return Err(Control::Jump(target));
                }
            }
            InstructionData::Call(Call(target)) => {
                let sp = self[SP].wrapping_sub(4);
                let stack_addr = self.translate(sp, Access::Write)?;
                self.write_word(stack_addr, self[PC] + 6)?;
                self[SP] = sp;
                return Err(Control::Jump(target));
            }
            InstructionData::CallReg(CallReg(ra)) => {
                let target = self[ra];
                let sp = self[SP].wrapping_sub(4);
                let stack_addr = self.translate(sp, Access::Write)?;
                self.write_word(stack_addr, self[PC] + 2)?;
                self[SP] = sp;
                return Err(Control::Jump(target));
            }
            InstructionData::Ret(Ret) => {
                let sp_addr = self.translate(self[SP], Access::Read)?;
                let target_addr = self.read_word(sp_addr)?;
                self[SP] = self[SP].wrapping_add(4);
                return Err(Control::Jump(target_addr));
            }
        };
        Ok(())
    }

    #[inline]
    pub fn get_cflag(&mut self, flag: CFlagBit) -> bool {
        0 != (self[CFLAGS] & (flag as u32))
    }

    #[inline]
    pub fn get_flag(&mut self, flag: FlagBit) -> bool {
        0 != (self[FLAGS] & (flag as u32))
    }

    #[inline]
    pub fn set_cflag(&mut self, flag: CFlagBit, value: bool) {
        if value {
            self[CFLAGS] |= flag as u32;
        } else {
            self[CFLAGS] &= !(flag as u32);
        }
    }

    #[inline]
    pub fn set_flag(&mut self, bit: FlagBit, value: bool) {
        if value {
            self[FLAGS] |= bit as u32;
        } else {
            self[FLAGS] &= !(bit as u32);
        }
    }

    fn syscall(&mut self) -> Result<!> {
        self.raise_interrupt(InterruptInfo::Syscall)
    }

    fn debug(&self) {
        eprintln!("Emulator:");
        eprintln!("  {:5} {: >13} {:>4} bin", "reg", "dec", "hex");
        eprintln!("  {:-<57}", "");
        for (reg, val) in self.registers {
            eprintln!("  {: <5} {val:13} {val:4x} {val:032b}", format!("{reg:?}"));
        }
        eprintln!("  {:-<57}", "");
        for (reg, val) in self.control {
            eprintln!("  {: <5} {val:13} {val:4x} {val:032b}", format!("{reg:?}"));
        }
    }

    /// a 32-bit store to a device port; false if `addr` is not one
    fn port_store(&mut self, addr: u32, value: u32) -> bool {
        if addr == self.port(TIMER_PORT_OFFSET) {
            self.timer_interval = value;
            self.timer_count = 0;
        } else if addr == self.port(DISK_BLOCK_PORT_OFFSET) {
            self.disk_block = value;
        } else if addr == self.port(DISK_ADDR_PORT_OFFSET) {
            self.disk_addr = value;
        } else if addr == self.port(DISK_CMD_PORT_OFFSET) {
            self.disk_status = self.disk_command(value);
        } else {
            return false;
        }
        true
    }

    fn disk_command(&mut self, command: u32) -> u32 {
        if command != DISK_READ && command != DISK_WRITE {
            return DISK_BAD_COMMAND;
        }
        let block = self.disk_block as usize * BLOCK_SIZE as usize;
        let size = BLOCK_SIZE as usize;
        if block + size > self.disk.len() {
            return DISK_BAD_BLOCK;
        }
        let addr = self.disk_addr as usize;
        if addr + size > self.memory.len() {
            return DISK_BAD_ADDR;
        }
        if command == DISK_READ {
            self.memory[addr..addr + size].copy_from_slice(&self.disk[block..block + size]);
        } else {
            self.disk[block..block + size].copy_from_slice(&self.memory[addr..addr + size]);
        }
        DISK_OK
    }

    /// count an instruction towards the timer, raising its interrupt when due
    fn tick(&mut self) -> Result<()> {
        if self.timer_interval == 0 || self.get_cflag(DisableInterrupts) {
            return Ok(());
        }
        self.timer_count += 1;
        if self.timer_count >= self.timer_interval {
            self.timer_count = 0;
            self.raise_interrupt(InterruptInfo::Timer)?;
        }
        Ok(())
    }

    pub fn load_and_execute(&mut self) -> Result<()> {
        let insn_result = self
            .tick()
            .and_then(|_| self.load())
            .and_then(|_| self.execute());

        match insn_result {
            Err(Control::Interrupt) => {
                let irno = self[CR];
                if !self[CVT].is_multiple_of(4) {
                    return Err(anyhow!("CVT misaligned").into());
                }
                if self[CVT] == 0 {
                    return Err(anyhow!("CVT unset").into());
                }
                let addr = self[CVT] + 4 * irno;
                self[PC] = self.read_word(addr)?;
                self[CPR] = 1;
            }
            Err(Control::Jump(addr)) => {
                if !addr.is_multiple_of(2) {
                    return Err(anyhow!("jump to non-aligned address {addr:4x}").into());
                }
                self[PC] = addr;
            }
            Ok(insr) => {
                self[PC] += 2 * insr.size();
                return Ok(());
            }
            Err(e) => return Err(e),
        };

        Ok(())
    }

    pub fn memcpy(&mut self, addr: u32, bytes: &[u8]) -> anyhow::Result<()> {
        self.check_bounds(addr, bytes.len() as u32)?;
        let end = addr as usize + bytes.len();
        self.memory[addr as usize..end].copy_from_slice(bytes);
        Ok(())
    }
}

impl IndexMut<DataRegister> for Emulator {
    fn index_mut(&mut self, index: DataRegister) -> &mut Self::Output {
        &mut self.registers[index]
    }
}

impl Index<DataRegister> for Emulator {
    type Output = u32;

    fn index(&self, index: DataRegister) -> &Self::Output {
        &self.registers[index]
    }
}

impl IndexMut<ControlRegister> for Emulator {
    fn index_mut(&mut self, index: ControlRegister) -> &mut Self::Output {
        &mut self.control[index]
    }
}

impl Index<ControlRegister> for Emulator {
    type Output = u32;

    fn index(&self, index: ControlRegister) -> &Self::Output {
        &self.control[index]
    }
}
