use ash_asm::ControlRegister::CFLAGS;
use ash_asm::DataRegister::{D0, D1, D2, D3, FP, PC, SP};
use ash_asm::instructions::*;
use ash_emulator::{Control, Emulator};

use InstructionData as I;

fn run(prog: &[I], setup: impl FnOnce(&mut Emulator)) -> Emulator {
    let mut emu = Emulator::new(0x10000).unwrap();
    emu[PC] = 0x100;
    emu[SP] = 0x1000;
    setup(&mut emu);
    let mut bytes = Vec::new();
    for insn in prog
        .iter()
        .chain(&[I::MovImm32(MovImm32(D0, 1)), I::Ctlw(Ctlw(CFLAGS))])
    {
        insn.encode(&mut bytes).unwrap();
    }
    emu.memory[0x100..0x100 + bytes.len()].copy_from_slice(&bytes);
    for _ in 0..1000 {
        match emu.load_and_execute() {
            Ok(()) => {}
            Err(Control::Halt) => return emu,
            Err(e) => panic!("{e:?}"),
        }
    }
    panic!("did not halt");
}

#[test]
fn sub_word_loads_zero_extend_and_stores_leave_neighbours() {
    let emu = run(
        &[
            I::MovImm32(MovImm32(D1, 0x2000)),
            I::MovImm32(MovImm32(D2, 0xAABBCCDD)),
            I::Store32(Store32(D1, D2)),
            // overwrite one byte and one halfword
            I::MovImm32(MovImm32(D2, 0x1234_5611)),
            I::Store8(Store8(D1, D2)),
            I::MovImm32(MovImm32(D3, 0x2002)),
            I::MovImm32(MovImm32(D2, 0xFFFF_7788)),
            I::Store16(Store16(D3, D2)),
            I::Load32(Load32(D0, D1)),
            I::Load8(Load8(D2, D1)),
            I::Load16(Load16(D3, D1)),
        ],
        |_| {},
    );
    // little endian: bytes DD CC BB AA -> 11 CC 88 77 after the two stores
    assert_eq!(emu[D2], 0x11);
    assert_eq!(emu[D3], 0xCC11);
    assert_eq!(emu.read_word(0x2000).unwrap(), 0x7788_CC11);
}

#[test]
fn bit_ops_and_shifts() {
    let emu = run(
        &[
            I::MovImm32(MovImm32(D1, 0b1100)),
            I::MovImm32(MovImm32(D2, 0b1010)),
            I::And32(And32(D1, D2)), // 1000
            I::MovImm32(MovImm32(D3, 0b0101)),
            I::Or32(Or32(D3, D1)), // 1101
            I::MovImm32(MovImm32(D2, 0b0110)),
            I::Xor32(Xor32(D2, D3)), // 1011
            I::MovImm32(MovImm32(FP, 1)),
            I::ShlImm(ShlImm(FP, 31)),
            I::ShrImm(ShrImm(FP, 30)), // 2
        ],
        |_| {},
    );
    assert_eq!(emu[D1], 0b1000);
    assert_eq!(emu[D3], 0b1101);
    assert_eq!(emu[D2], 0b1011);
    assert_eq!(emu[FP], 2);
}

#[test]
fn register_shifts_and_immediate_masks() {
    let emu = run(
        &[
            I::MovImm32(MovImm32(D1, 0xF0)),
            I::MovImm32(MovImm32(D2, 4)),
            I::Shr32(Shr32(D1, D2)), // 0x0F
            I::MovImm32(MovImm32(D3, 3)),
            I::Shl32(Shl32(D1, D3)), // 0x78
            I::AndImm32(AndImm32(D1, 0x3C)),
            I::OrImm32(OrImm32(D1, 0x100)),
            I::XorImm32(XorImm32(D1, 0xFFFF_FFFF)),
            // a shift by 32 or more wraps to the low 5 bits instead of panicking
            I::MovImm32(MovImm32(D2, 1)),
            I::MovImm32(MovImm32(D3, 33)),
            I::Shl32(Shl32(D2, D3)),
        ],
        |_| {},
    );
    assert_eq!(emu[D1], !(0x38 | 0x100));
    assert_eq!(emu[D2], 2);
}
