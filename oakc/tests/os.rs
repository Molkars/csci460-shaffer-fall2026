//! Runs os/os.oak in the emulator with throwaway user programs (os/test/*.oak)
//! embedded in the kernel image.

use std::fs;
use std::path::PathBuf;

use ash_asm::binary::Binary;
use ash_emulator::{Control, Emulator};
use ash_asm::DataRegister::PC;
use chisel::Source;

const USER_BASE: u32 = 0x4000_0000;

fn os_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../os")
}

fn src(path: &str) -> std::rc::Rc<Source> {
    let p = os_dir().join(path);
    Source::new(p.display().to_string(), &fs::read_to_string(&p).unwrap())
}

fn build(out: oakc::BinOutput) -> Vec<u8> {
    for d in &out.diagnostics {
        eprintln!("{d}");
    }
    out.bytes.expect("compile failed")
}

/// a user program: linked at USER_BASE, with the syscall library
fn user(path: &str) -> Vec<u8> {
    build(oakc::compile_bin_opts(
        src(path),
        &[src("core.oak"), src("user.oak")],
        USER_BASE,
        &[],
    ))
}

/// the kernel, with `boot` from `boot_path` and the programs embedded by name
fn kernel(boot_path: &str, progs: &[(&str, &str)]) -> Vec<u8> {
    let embeds: Vec<(String, Vec<u8>)> = progs
        .iter()
        .map(|(n, p)| (n.to_string(), user(p)))
        .collect();
    build(oakc::compile_bin_opts(
        src("os.oak"),
        &[src("core.oak"), src(boot_path)],
        ash_asm::binary::CODEBASE,
        &embeds,
    ))
}

/// run the kernel to the halt (16 MiB of RAM); returns the machine
fn run(bin: &[u8]) -> Emulator {
    let mut emu = Emulator::new(16 << 20).unwrap();
    let bin = Binary::decode(bin).unwrap();
    emu[PC] = bin.load_into(&mut emu.memory).unwrap();
    for _ in 0..50_000_000 {
        match emu.load_and_execute() {
            Ok(()) => {}
            Err(Control::Halt) => return emu,
            Err(e) => panic!("machine stopped: {e}, pc {:#x}", emu[PC]),
        }
    }
    panic!("did not halt");
}

#[test]
fn processes_interleave_and_a_fault_kills_only_its_process() {
    let bin = kernel(
        "test/boot.oak",
        &[("A", "test/a.oak"), ("B", "test/b.oak"), ("C", "test/c.oak")],
    );
    let emu = run(&bin);
    let out = String::from_utf8_lossy(&emu.console).to_string();
    // round robin: A B C, then C faults; A and B go on to finish
    assert_eq!(out, "ABCABAB");
}

#[test]
fn the_timer_preempts_a_process_that_never_yields() {
    let bin = kernel(
        "test/boot_preempt.oak",
        &[("HOG", "test/hog.oak"), ("QUICK", "test/quick.oak")],
    );
    let emu = run(&bin);
    // HOG spins without yielding; the timer moves the cpu on, so QUICK gets to
    // write first
    assert_eq!(String::from_utf8_lossy(&emu.console), "QH");
}

/// a user program built from its source with `edits` (from, to) applied
fn user_edited(path: &str, edits: &[(&str, &str)]) -> Vec<u8> {
    let p = os_dir().join(path);
    let mut text = fs::read_to_string(&p).unwrap();
    for (from, to) in edits {
        assert!(text.contains(from), "{from} not in {path}");
        text = text.replace(from, to);
    }
    build(oakc::compile_bin_opts(
        Source::new(p.display().to_string(), &text),
        &[src("core.oak"), src("user.oak")],
        USER_BASE,
        &[],
    ))
}

const GUN: [&str; 9] = [
    "........................O...........",
    "......................O.O...........",
    "............OO......OO............OO",
    "...........O...O....OO............OO",
    "OO........O.....O...OO..............",
    "OO........O...O.OO....O.O...........",
    "..........O.....O.......O...........",
    "...........O...O....................",
    "............OO......................",
];

type Grid = [[bool; 64]; 32];

/// one generation of life on the 64x32 torus
fn life(g: &Grid) -> Grid {
    let mut n = [[false; 64]; 32];
    for y in 0..32 {
        for x in 0..64 {
            let mut c = 0;
            for dy in [31, 0, 1] {
                for dx in [63, 0, 1] {
                    if (dy, dx) != (0, 0) && g[(y + dy) % 32][(x + dx) % 64] {
                        c += 1;
                    }
                }
            }
            n[y][x] = c == 3 || (c == 2 && g[y][x]);
        }
    }
    n
}

fn frame(g: &Grid) -> String {
    let mut s = String::from("\x1b7\x1b[H");
    for row in g {
        s.extend(row.iter().map(|&c| if c { '#' } else { '.' }));
        s.push('\n');
    }
    s.push_str("\x1b8");
    s
}

#[test]
fn gol_runs_a_gosper_glider_gun() {
    // a few generations and no delay: the program's own 120 generations take tens
    // of millions of instructions, too many for a test that traces each one
    let generations = 5;
    let gol = user_edited(
        "gol.oak",
        &[
            ("GENERATIONS const = 120", &format!("GENERATIONS const = {generations}")),
            ("DELAY const = 3000", "DELAY const = 0"),
        ],
    );
    let bin = build(oakc::compile_bin_opts(
        src("os.oak"),
        &[src("core.oak"), src("test/boot_gol.oak")],
        ash_asm::binary::CODEBASE,
        &[("GOL".to_string(), gol)],
    ));
    let emu = run(&bin);
    let out = String::from_utf8_lossy(&emu.console).to_string();

    let mut g: Grid = [[false; 64]; 32];
    for (y, row) in GUN.iter().enumerate() {
        for (x, c) in row.chars().enumerate() {
            g[y + 2][x + 2] = c == 'O';
        }
    }
    // first the layout: scroll region from row 34, below the board, cursor there
    let mut want = String::from("\x1b[34;r\x1b[34;1H");
    for _ in 0..generations {
        want.push_str(&frame(&g));
        g = life(&g);
    }
    assert_eq!(out, want);
}
