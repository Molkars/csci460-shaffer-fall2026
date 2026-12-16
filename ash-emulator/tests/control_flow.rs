use ash_asm::ControlRegister::{CDIR, CFLAGS, CPR};
use ash_asm::DataRegister::{D0, D1, D2, D3, PC, SP};
use ash_asm::instructions::*;
use ash_emulator::{Control, Emulator};

use InstructionData as I;

/// encode `prog` and copy it into memory at `at`
fn load(emu: &mut Emulator, at: u32, prog: &[I]) {
    let mut bytes = Vec::new();
    for insn in prog {
        insn.encode(&mut bytes).unwrap();
    }
    emu.memory[at as usize..at as usize + bytes.len()].copy_from_slice(&bytes);
}

/// setting the halt bit in CFLAGS stops the machine
fn halt() -> [I; 2] {
    [I::MovImm32(MovImm32(D0, 1)), I::Ctlw(Ctlw(CFLAGS))]
}

fn run(emu: &mut Emulator) {
    for _ in 0..1000 {
        match emu.load_and_execute() {
            Ok(()) => {}
            Err(Control::Halt) => return,
            Err(e) => panic!("{e:?}"),
        }
    }
    panic!("did not halt");
}

fn machine() -> Emulator {
    let mut emu = Emulator::new(0x10000).unwrap();
    emu[PC] = 0x100;
    emu[SP] = 0x1000;
    emu
}

#[test]
fn call_and_ret() {
    let mut emu = machine();
    // main: call f, then d1 = 7, then halt
    let mut main = vec![
        I::Call(Call(0x200)),
        I::MovImm32(MovImm32(D1, 7)),
    ];
    main.extend(halt());
    load(&mut emu, 0x100, &main);
    // f: d2 = 42, ret
    load(
        &mut emu,
        0x200,
        &[I::MovImm32(MovImm32(D2, 42)), I::Ret(Ret)],
    );
    run(&mut emu);
    assert_eq!(emu[D2], 42, "callee ran");
    assert_eq!(emu[D1], 7, "returned to the instruction after the call");
    assert_eq!(emu[SP], 0x1000, "stack is balanced");
    // the return address was the instruction after the 3-word call
    assert_eq!(emu.read_word(0x1000 - 4).unwrap(), 0x106);
}

#[test]
fn call_reg_and_nested_calls() {
    let mut emu = machine();
    // main: d3 = f; call d3; halt
    let mut main = vec![
        I::MovImm32(MovImm32(D3, 0x200)),
        I::CallReg(CallReg(D3)),
        I::MovImm32(MovImm32(D1, 1)),
    ];
    main.extend(halt());
    load(&mut emu, 0x100, &main);
    // f calls g, then sets d2 = 2 after it returns
    load(
        &mut emu,
        0x200,
        &[
            I::Call(Call(0x300)),
            I::MovImm32(MovImm32(D2, 2)),
            I::Ret(Ret),
        ],
    );
    // g: d0 is free to use here
    load(&mut emu, 0x300, &[I::AddImm6(AddImm6(D1, 10)), I::Ret(Ret)]);
    run(&mut emu);
    // g added 10 to d1 before main overwrote it with 1
    assert_eq!(emu[D1], 1);
    assert_eq!(emu[D2], 2);
    assert_eq!(emu[SP], 0x1000);
}

#[test]
fn counting_loop() {
    let mut emu = machine();
    // d1 = 3; d2 = 0; do { d2 += d1; d1 -= 1 } while d1 != 0
    // the cjump is 3 words past `loop:`, so it jumps back 3 words
    let mut prog = vec![
        I::MovImm32(MovImm32(D1, 3)),
        I::MovImm32(MovImm32(D2, 0)),
        // loop:
        I::Add32(Add32(D2, D1)),
        I::SubImm6(SubImm6(D1, 1)),
        I::Nz(Nz(D1)),
        I::CJumpShort(CJumpShort((-3i8) as u8)),
    ];
    prog.extend(halt());
    load(&mut emu, 0x100, &prog);
    run(&mut emu);
    assert_eq!(emu[D2], 3 + 2 + 1);
    assert_eq!(emu[D1], 0);
}

#[test]
fn long_jumps_and_untaken_branches() {
    let mut emu = machine();
    // d1 = 5; eq d1, 5 is true so the cjump is taken and skips `d2 = 1`
    // then `ne d1, 5` is false so the next cjump is not taken and `d3 = 3` runs
    let mut prog = vec![
        I::MovImm32(MovImm32(D1, 5)),
        I::EqImm32(EqImm32(D1, 5)),
        I::CJump(CJump(0x200)),
        I::MovImm32(MovImm32(D2, 1)),
    ];
    prog.extend(halt());
    load(&mut emu, 0x100, &prog);
    let mut at = vec![
        I::NeImm32(NeImm32(D1, 5)),
        I::CJump(CJump(0x400)),
        I::MovImm32(MovImm32(D3, 3)),
        I::Jump(Jump(0x300)),
    ];
    at.push(I::Nop(Nop));
    load(&mut emu, 0x200, &at);
    load(&mut emu, 0x300, &halt());
    // 0x400 would only be reached if the untaken cjump were taken: leave it zeroed
    run(&mut emu);
    assert_eq!(emu[D2], 0, "taken cjump skipped the store");
    assert_eq!(emu[D3], 3, "untaken cjump fell through");
}

#[test]
fn compares_are_unsigned() {
    let mut emu = machine();
    // 0xFFFF_FFFF is the largest value, not -1
    let mut prog = vec![
        I::MovImm32(MovImm32(D1, 0xFFFF_FFFF)),
        I::LtImm32(LtImm32(D1, 1)),
        // not taken: 0xFFFF_FFFF < 1 is false
        I::CJumpShort(CJumpShort(3)),
        I::MovImm32(MovImm32(D2, 9)),
    ];
    prog.extend(halt());
    load(&mut emu, 0x100, &prog);
    run(&mut emu);
    assert_eq!(emu[D2], 9);
}

/// with paging on, jump and call targets are virtual: `pc` is translated when it is fetched,
/// not when the jump runs
#[test]
fn paging_jumps_and_calls_use_virtual_addresses() {
    let mut emu = machine();
    // page dir at 0x1000, page table at 0x2000, both only ever read physically
    // virtual 0x5000 -> phys 0x8000 (main), 0x6000 -> 0x9000 (f), 0x7000 -> 0xA000 (stack),
    // 0x9000 -> 0xB000 (where main jumps to halt)
    const PRESENT_WRITE: u32 = 0b11;
    emu.write_word(0x1000, 0x2000 | PRESENT_WRITE).unwrap();
    for (page, phys) in [(5u32, 0x8000u32), (6, 0x9000), (7, 0xA000), (9, 0xB000)] {
        emu.write_word(0x2000 + 4 * page, phys | PRESENT_WRITE).unwrap();
    }
    emu[CDIR] = 0x1000;
    emu[CPR] = 1;
    emu[PC] = 0x5000;
    emu[SP] = 0x8000;

    // main: call f; d1 = 7; jump to the halt on another page
    load(
        &mut emu,
        0x8000,
        &[
            I::Call(Call(0x6000)),
            I::MovImm32(MovImm32(D1, 7)),
            I::Jump(Jump(0x9000)),
        ],
    );
    // f: d2 = 42; ret
    load(
        &mut emu,
        0x9000,
        &[I::MovImm32(MovImm32(D2, 42)), I::Ret(Ret)],
    );
    load(&mut emu, 0xB000, &halt());
    run(&mut emu);

    assert_eq!(emu[D2], 42);
    assert_eq!(emu[D1], 7);
    assert_eq!(emu[SP], 0x8000);
    // the saved return address is virtual (0x5000 + 6), stored at phys 0xA000 + 0xFFC
    assert_eq!(emu.read_word(0xAFFC).unwrap(), 0x5006);
}
