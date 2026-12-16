//! Runs the OS image and records, for each window of instructions, how many
//! accesses each physical frame received: instruction fetches, loads, stores,
//! and the stack traffic of `call` and `ret`. Each frame is labelled with an
//! owner (kernel, or the process whose pages it holds) and a kind (text, const,
//! data, bss, stack, page tables, kernel allocations, device ports).
//!
//! It drives the emulator as a library and works out each instruction's
//! addresses itself before running it, so the emulator is unchanged. The
//! emulator prints a trace line per instruction on stdout; send it to /dev/null.
//!
//! Windows grow geometrically (a log time axis), so boot and process creation
//! are as visible as the long steady state; `edges` gives each window's first
//! instruction.
//!
//! usage: memtrace OS.BIN SHELL.BIN GOL.BIN STEPS BINS > /dev/null 2> out.json

use std::collections::{BTreeMap, HashMap};

use ash_asm::ControlRegister::{CDIR, CPR};
use ash_asm::DataRegister::{PC, SP};
use ash_asm::binary::Binary;
use ash_asm::instructions::*;
use ash_emulator::{Access, Control, Emulator};

const MEM: usize = 1024 * 1024;
const PAGE: u32 = 0x1000;
const USER_STACK_TOP: u32 = 0x8000_0000;

#[derive(Default)]
struct Frame {
    counts: Vec<u32>,
    /// kind votes: a frame takes the kind most of its accesses had
    kinds: HashMap<&'static str, u64>,
    owner: Option<String>,
}

fn kind_of(bin: &Binary, addr: u32) -> Option<&'static str> {
    bin.sections.iter().find_map(|s| {
        let start = bin.codebase + s.base;
        (addr >= start && addr < start + s.memsize).then_some(match s.name.as_str() {
            ".text" => "text",
            ".data" => "data",
            ".bss" => "bss",
            _ => "data",
        })
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let read = |p: &str| std::fs::read(p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let os_bytes = read(&args[1]);
    let os = Binary::decode(&os_bytes).expect("os image");
    let shell = Binary::decode(&read(&args[2])).expect("shell image");
    let gol = Binary::decode(&read(&args[3])).expect("gol image");
    let steps: u64 = args[4].parse().unwrap();
    let bins: usize = args[5].parse().unwrap();

    // embedded user images inside the kernel's .data are constant bytes
    let data = os.section(".data").expect(".data");
    let data_start = os.codebase + data.base;
    let mut consts = Vec::new();
    for path in [&args[2], &args[3]] {
        let needle = read(path);
        if let Some(off) = data.data.windows(needle.len()).position(|w| w == needle.as_slice()) {
            consts.push((data_start + off as u32, data_start + (off + needle.len()) as u32));
        }
    }
    let image_end = os.sections.iter().map(|s| os.codebase + s.base + s.memsize).max().unwrap();
    let tables_start = image_end.next_multiple_of(PAGE);
    let tables_end = tables_start + PAGE * (MEM as u32 / PAGE).div_ceil(1024);

    let mut emu = Emulator::new(MEM).unwrap();
    emu.disk.resize(MEM, 0);
    emu[PC] = os.load_into(&mut emu.memory).unwrap();
    emu.write_word(4, os_bytes.len() as u32).unwrap();

    let mut frames: BTreeMap<u32, Frame> = BTreeMap::new();
    // page directories in the order processes were created: shell, then gol
    let mut dirs: Vec<u32> = Vec::new();
    // window t covers instructions [edges[t], edges[t + 1])
    // the first window is the first 1,000 instructions
    let first = 1000f64;
    let edges: Vec<u64> = (0..=bins)
        .map(|t| match t {
            0 => 0,
            _ => (first * (steps as f64 / first).powf((t - 1) as f64 / (bins - 1) as f64)) as u64,
        })
        .collect();
    let mut t = 0usize;
    let mut first_user: Option<u64> = None;
    let mut ran = 0u64;

    let note = |frames: &mut BTreeMap<u32, Frame>, phys: u32, kind: &'static str, owner: &str, t: usize| {
        let f = frames.entry(phys / PAGE).or_default();
        if f.counts.is_empty() {
            f.counts = vec![0; bins];
        }
        f.counts[t] += 1;
        *f.kinds.entry(kind).or_default() += 1;
        if f.owner.is_none() || owner != "kernel" {
            f.owner = Some(owner.to_string());
        }
    };

    while ran < steps {
        while t + 1 < bins && ran >= edges[t + 1] {
            t += 1;
        }
        let user = emu.control[CPR] == 2;
        if user && first_user.is_none() {
            first_user = Some(ran);
        }
        let owner = if user {
            let dir = emu.control[CDIR];
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
            dirs.iter().position(|&d| d == dir).map_or("user", |i| ["shell", "gol"].get(i).copied().unwrap_or("user"))
        } else {
            "kernel"
        };
        // what kind of memory a virtual address is, in the current mode
        let classify = |virt: u32, phys: u32, stack: bool| -> &'static str {
            if stack {
                return "stack";
            }
            if user {
                let bin = if owner == "gol" { &gol } else { &shell };
                if virt >= USER_STACK_TOP - PAGE && virt < USER_STACK_TOP {
                    return "stack";
                }
                return kind_of(bin, virt).unwrap_or("data");
            }
            if phys < PAGE {
                "data" // the boot block: memory size and image length
            } else if phys >= MEM as u32 - PAGE {
                "ports"
            } else if consts.iter().any(|&(a, b)| phys >= a && phys < b) {
                "const"
            } else if let Some(k) = kind_of(&os, phys) {
                k
            } else if phys >= tables_start && phys < tables_end {
                "page tables"
            } else {
                "kernel alloc"
            }
        };

        let mut touch = |emu: &Emulator, virt: u32, acc: Access, stack: bool| {
            if let Ok(phys) = emu.try_translate(virt, acc) {
                let kind = classify(virt, phys, stack);
                // the kernel reaching into a user frame keeps the frame's owner
                note(&mut frames, phys, kind, owner, t);
            }
        };

        // fetch, then decode the instruction ourselves to find its data access
        let pc = emu[PC];
        touch(&emu, pc, Access::Read, false);
        let half = |at: u32| {
            emu.try_translate(at, Access::Read).ok().and_then(|a| emu.read_half(a).ok()).unwrap_or(0)
        };
        if let Ok(insn) = InstructionData::decode(half(pc), half(pc + 2), half(pc + 4)) {
            let sp = emu[SP];
            match insn {
                InstructionData::Load32(Load32(_, src))
                | InstructionData::Load16(Load16(_, src))
                | InstructionData::Load8(Load8(_, src)) => touch(&emu, emu[src], Access::Read, false),
                InstructionData::Store32(Store32(dst, _))
                | InstructionData::Store16(Store16(dst, _))
                | InstructionData::Store8(Store8(dst, _)) => touch(&emu, emu[dst], Access::Write, false),
                InstructionData::Call(_) | InstructionData::CallReg(_) => {
                    touch(&emu, sp.wrapping_sub(4), Access::Write, true)
                }
                InstructionData::Ret(_) => touch(&emu, sp, Access::Read, true),
                _ => {}
            }
        }

        match emu.load_and_execute() {
            Ok(()) => {}
            Err(Control::Halt) => break,
            Err(e) => {
                eprintln!("stopped: {e:?}");
                break;
            }
        }
        ran += 1;
    }

    let rows: Vec<_> = frames
        .into_iter()
        .map(|(frame, f)| {
            let kind = f.kinds.iter().max_by_key(|(_, n)| **n).map_or("data", |(k, _)| *k);
            serde_json::json!({
                "frame": frame,
                "owner": f.owner.unwrap_or_else(|| "kernel".into()),
                "kind": kind,
                "counts": f.counts,
            })
        })
        .collect();
    let out = serde_json::json!({
        "instructions": ran,
        "edges": edges,
        "first_user": first_user,
        "frames": rows,
    });
    eprintln!("{out}");
}
