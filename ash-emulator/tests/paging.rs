use ash_asm::ControlRegister::{CDIR, CPR};
use ash_asm::DataRegister::{D0, PC};
use ash_asm::instructions::*;
use ash_emulator::Emulator;

/// An instruction at the end of a virtual page whose immediate is in the next
/// page, when the two pages are not next to each other in memory, still reads
/// its whole immediate.
#[test]
fn an_instruction_can_straddle_two_pages_that_are_not_adjacent() {
    let mut emu = Emulator::new(0x100000).unwrap();
    let (dir, table) = (0x10000u32, 0x11000u32);
    let (page0, page1) = (0x30000u32, 0x50000u32);
    // virtual 0x0000 -> page0, 0x1000 -> page1 (present, writable, user bits)
    emu.write_word(dir, table | 0b111).unwrap();
    emu.write_word(table, page0 | 0b111).unwrap();
    emu.write_word(table + 4, page1 | 0b111).unwrap();

    // `movimm32 $d0, 0x12345678` is 6 bytes: put it at virtual 0xFFC, so the
    // opcode and half the immediate end the first page and the rest starts the second
    let mut bytes = Vec::new();
    InstructionData::MovImm32(MovImm32(D0, 0x1234_5678))
        .encode(&mut bytes)
        .unwrap();
    assert_eq!(bytes.len(), 6);
    emu.memory[(page0 + 0xFFC) as usize..][..4].copy_from_slice(&bytes[..4]);
    emu.memory[page1 as usize..][..2].copy_from_slice(&bytes[4..]);

    emu[CDIR] = dir;
    emu[CPR] = 1;
    emu[PC] = 0xFFC;
    emu.load_and_execute().unwrap();
    assert_eq!(emu[D0], 0x1234_5678);
    assert_eq!(emu[PC], 0x1002);
}
