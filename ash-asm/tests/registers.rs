use std::collections::HashSet;

use ash_asm::{ControlRegister, DataRegister};

#[test]
fn data_register_table() {
    // the table is generated from the enum, so spell out what we expect
    assert_eq!(
        DataRegister::TABLE,
        [
            ("PC", 0),
            ("D0", 1),
            ("D1", 2),
            ("D2", 3),
            ("D3", 4),
            ("D4", 5),
            ("FP", 6),
            ("SP", 7),
            ("IR", 8),
            ("DR", 9),
            ("S", 14),
            ("FLAGS", 15),
        ]
    );
}

#[test]
fn all_and_table_agree() {
    assert_eq!(DataRegister::ALL.len(), DataRegister::TABLE.len());
    for (r, (name, value)) in DataRegister::ALL.iter().zip(DataRegister::TABLE) {
        assert_eq!((r.name(), r.value()), (*name, *value));
    }
    assert_eq!(DataRegister::iterator().count(), DataRegister::ALL.len());

    assert_eq!(ControlRegister::ALL.len(), ControlRegister::TABLE.len());
    for (r, (name, value)) in ControlRegister::ALL.iter().zip(ControlRegister::TABLE) {
        assert_eq!((r.name(), r.value()), (*name, *value));
    }
}

#[test]
fn discriminants_are_unique_and_fit_an_operand() {
    // register operands are 4 bits wide in the instruction encoding
    let values: HashSet<_> = DataRegister::TABLE.iter().map(|(_, v)| *v).collect();
    assert_eq!(values.len(), DataRegister::ALL.len());
    assert!(values.iter().all(|&v| v < 16));

    let names: HashSet<_> = DataRegister::TABLE.iter().map(|(n, _)| *n).collect();
    assert_eq!(names.len(), DataRegister::ALL.len());
}

#[test]
fn control_registers_count_up_from_zero() {
    for (i, (_, v)) in ControlRegister::TABLE.iter().enumerate() {
        assert_eq!(*v as usize, i);
    }
    assert_eq!(ControlRegister::TABLE[0].0, "CX");
    assert_eq!(ControlRegister::TABLE.last().unwrap().0, "CFLAGS");
}

#[test]
fn lookups_roundtrip() {
    for &r in DataRegister::ALL {
        assert_eq!(DataRegister::try_from(r.value()), Ok(r));
        assert_eq!(DataRegister::from_name(r.name()), Some(r));
        assert_eq!(DataRegister::from_name(&r.name().to_lowercase()), Some(r));
    }
    assert_eq!(DataRegister::try_from(11), Err(11));
    assert_eq!(DataRegister::try_from(0xFFFF), Err(0xFFFF));
    assert_eq!(DataRegister::from_name("nope"), None);
    assert_eq!(DataRegister::from_name(""), None);
    assert_eq!(DataRegister::from_name("fp"), Some(DataRegister::FP));
    assert_eq!(
        ControlRegister::from_name("cdir"),
        Some(ControlRegister::CDIR)
    );
    assert_eq!(ControlRegister::try_from(99), Err(99));
}

#[test]
fn control_register_numbers_fit_an_operand() {
    // the `cccc` field is 4 bits wide
    assert!(ControlRegister::TABLE.iter().all(|(_, v)| *v < 16));
}

#[test]
fn operand_types_follow_the_pattern_letters() {
    use ash_asm::{INSTRUCTIONS, OperandType::*};
    let ops = |m: &str| {
        INSTRUCTIONS
            .iter()
            .find(|i| i.mnemonic == m)
            .unwrap()
            .operands
    };
    assert_eq!(ops("ctlr"), [ControlRegister]);
    assert_eq!(ops("ctlw"), [ControlRegister]);
    assert_eq!(ops("mov32"), [Register, Register]);
    assert_eq!(ops("load32"), [Register, Register]);
    assert_eq!(ops("store32"), [Register, Register]);
    assert_eq!(ops("movimm32"), [Register, Immediate]);
    assert_eq!(ops("syscall"), []);
}
