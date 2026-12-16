use ash_asm::instructions::*;
use ash_asm::*;
use rand::{RngExt, SeedableRng, rngs::StdRng};

fn words(bytes: &[u8]) -> Vec<u16> {
    bytes
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect()
}

/// extension-word samples: edge values plus seeded random ones (reproducible)
fn ext_samples() -> Vec<(u16, u16)> {
    let mut rng = StdRng::seed_from_u64(0xA5A5);
    let edges = [0u16, 1, 0x7FFF, 0x8000, 0xFFFF];
    let mut v: Vec<(u16, u16)> = edges
        .iter()
        .flat_map(|&a| edges.iter().map(move |&b| (a, b)))
        .collect();
    v.extend((0..8).map(|_| (rng.random::<u16>(), rng.random::<u16>())));
    v
}

/// Every possible first word. Each must either match no instruction (-> UnknownInstruction),
/// or match exactly one, and if it decodes, re-encoding must reproduce exactly the words it used.
#[test]
fn exhaustive_first_word_roundtrip() {
    let ext = ext_samples();
    let mut decoded = vec![0usize; INSTRUCTIONS.len()];

    for insr in 0..=u16::MAX {
        let hits: Vec<usize> = INSTRUCTIONS
            .iter()
            .enumerate()
            .filter(|(_, i)| insr & i.mask == i.value)
            .map(|(n, _)| n)
            .collect();
        assert!(
            hits.len() <= 1,
            "{insr:016b} matches several instructions: {hits:?}"
        );

        let Some(&n) = hits.first() else {
            assert!(
                matches!(InstructionData::decode(insr, 0, 0), Err(DecodeError::UnknownInstruction(w)) if w == insr),
                "{insr:016b} matches nothing but did not yield UnknownInstruction"
            );
            continue;
        };
        let info = &INSTRUCTIONS[n];
        let has_reg = info
            .operands
            .iter()
            .any(|o| matches!(o, OperandType::Register | OperandType::ControlRegister));

        for &(d0, d1) in &ext {
            let data = match InstructionData::decode(insr, d0, d1) {
                Ok(d) => d,
                Err(DecodeError::UnknownRegister(w, v)) => {
                    assert!(
                        has_reg && w == insr,
                        "{} {insr:016b}: spurious UnknownRegister",
                        info.name
                    );
                    // only values past the last Register discriminant (D4 = 7) are invalid
                    assert!(
                        v > D4 as u16,
                        "{} {insr:016b}: valid register {v} rejected",
                        info.name
                    );
                    continue;
                }
                Err(e) => panic!("{} {insr:016b}: unexpected {e}", info.name),
            };
            // dispatch agrees with the per-instruction table entry
            assert_eq!((info.decode)(insr, d0, d1).unwrap(), data);
            assert_eq!(data.info().name, info.name);

            let mut bytes = Vec::new();
            data.encode(&mut bytes).unwrap();
            let w = words(&bytes);
            assert_eq!(
                w.len() as u32,
                data.size(),
                "{} {insr:016b}: size() vs encoded length",
                info.name
            );

            // canonical: encoding gives back the exact words consumed
            let mut src = vec![insr, d0, d1];
            src.truncate(w.len());
            assert_eq!(
                w, src,
                "{} {insr:016b} d0={d0:#06x} d1={d1:#06x}",
                info.name
            );

            // and decoding that again is a fixed point
            let pad = |k| w.get(k).copied().unwrap_or(0);
            assert_eq!(
                InstructionData::decode(pad(0), pad(1), pad(2)).unwrap(),
                data
            );
            decoded[n] += 1;
        }
    }

    // a table entry that never decodes anything would make the loop above vacuous
    for (n, c) in decoded.iter().enumerate() {
        assert!(
            *c > 0,
            "{} never decoded successfully",
            INSTRUCTIONS[n].name
        );
    }
}

/// Metadata invariants the macro should uphold for every instruction.
#[test]
fn info_is_consistent() {
    for (n, i) in INSTRUCTIONS.iter().enumerate() {
        assert_eq!(
            i.value & !i.mask,
            0,
            "{}: value has bits outside mask",
            i.name
        );
        assert_eq!(i.mnemonic, i.name.to_lowercase());
        assert!(!i.desc.is_empty(), "{}: missing doc comment", i.name);
        for j in &INSTRUCTIONS[n + 1..] {
            assert_ne!(i.mnemonic, j.mnemonic, "duplicate mnemonic");
        }
        // fixed bits alone (every operand field zero) must decode back to this instruction
        let d = InstructionData::decode(i.value, 0, 0).unwrap();
        assert_eq!(d.info().name, i.name);
    }
}
