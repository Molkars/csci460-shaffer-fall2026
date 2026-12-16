use std::process::ExitCode;

use ash_asm::ControlRegister::CPR;
use ash_asm::DataRegister::PC;
use ash_asm::binary::Binary;
pub use ash_emulator::Emulator;
use ash_emulator::Control;
use ash_util::Context;

#[allow(non_upper_case_globals)]
const KiB: usize = 1024;
#[allow(non_upper_case_globals)]
const MiB: usize = 1024 * KiB;
/// default RAM: 1 MiB
const DEFAULT_MEM: usize = MiB;

fn run(disk: Option<&str>, memsize: usize, image: &str) -> ash_emulator::Result<!> {
    let mut emu = Emulator::new(memsize)?;
    // a missing disk file is an empty disk, created when the machine halts; with no
    // file at all there is a 1 MiB disk in memory (the kernel's swap area)
    emu.disk = disk.map_or(Vec::new(), |path| std::fs::read(path).unwrap_or_default());
    emu.disk.resize(emu.disk.len().max(MiB).next_multiple_of(4096), 0);

    let bytes = std::fs::read(image).with_context(|| format!("unable to read {image}"))?;
    let bin = Binary::decode(&bytes).context("unable to decode the image")?;
    let entry = bin
        .load_into(&mut emu.memory)
        .context("unable to load the image into memory")?;
    emu[PC] = entry;
    emu.write_word(4, bytes.len() as u32)?;

    // stdin is the keyboard: a thread hands its bytes to the input port
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        for b in std::io::stdin().bytes().map_while(|b| b.ok()) {
            if tx.send(b).is_err() {
                break;
            }
        }
    });

    // The console goes to stderr. A terminal shows what was typed (and the shell
    // draws a screen around it) as bytes arrive, so a burst of output is written
    // in one piece, once the kernel hands the cpu back to user mode, rather than
    // a byte at a time between instructions.
    let mut shown = 0;
    let show = |emu: &Emulator, shown: &mut usize| {
        use std::io::Write;
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(&emu.console[*shown..]);
        let _ = err.flush();
        *shown = emu.console.len();
    };
    let ctl = loop {
        emu.input.extend(rx.try_iter());
        let result = emu.load_and_execute();
        if emu.console.len() > shown && emu[CPR] == 2 {
            show(&emu, &mut shown);
        }
        let Err(ctl) = result else {
            continue;
        };
        break ctl;
    };
    show(&emu, &mut shown);
    if let Some(path) = disk {
        std::fs::write(path, &emu.disk).context("unable to write the disk file")?;
    }
    if !matches!(ctl, Control::Halt) {
        return Err(ctl);
    }

    Err(ctl)
}

/// `--debug` / `-d` [`--port N`]: serve the HTML debugger instead of running
fn debug_main(args: &[String]) -> ExitCode {
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(8080);
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let bin = opt("--bin").unwrap_or_else(|| "./os/os.bin".into());
    let map = opt("--map");
    let dbg = match ash_emulator::debugger::Debugger::from_image_map(&bin, map.as_deref()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    match ash_emulator::server::serve(dbg, port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("server error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--debug" || a == "-d") {
        return debug_main(&args);
    }
    let disk = args
        .iter()
        .position(|a| a == "--disk")
        .and_then(|i| args.get(i + 1))
        .cloned();
    // RAM in KiB: `--mem 512`; small by default, so a program can run out of it
    let memsize = args
        .iter()
        .position(|a| a == "--mem")
        .and_then(|i| args.get(i + 1))
        .and_then(|n| n.parse::<usize>().ok())
        .map_or(DEFAULT_MEM, |kib| kib * KiB);
    let image = args
        .iter()
        .position(|a| a == "--bin")
        .and_then(|i| args.get(i + 1))
        .map_or("./os/os.bin", |s| s.as_str());
    // on a terminal the console gets a screen of its own (the alternate screen),
    // which is put back when the machine stops, or on Ctrl-C
    let screen = std::io::IsTerminal::is_terminal(&std::io::stderr());
    if screen {
        enter_screen();
    }
    let result = run(disk.as_deref(), memsize, image);
    if screen {
        leave_screen();
    }
    match result {
        Err(Control::Halt) => ExitCode::SUCCESS,
        Err(Control::Interrupt) => {
            eprintln!("Interrupt fell through");
            ExitCode::FAILURE
        }
        Err(Control::Jump(addr)) => {
            eprintln!("Jump fell through: {addr:#x}");
            ExitCode::FAILURE
        }
        Err(Control::Failure(e)) => {
            for item in e.chain().rev() {
                eprintln!("- {item}");
            }
            ExitCode::FAILURE
        }
    }
}

/// switch to the alternate screen, cleared; Ctrl-C switches back before exiting
fn enter_screen() {
    use std::io::Write;
    let mut err = std::io::stderr();
    let _ = err.write_all(b"\x1b[?1049h\x1b[2J\x1b[H");
    let _ = err.flush();
    unsafe {
        libc::signal(libc::SIGINT, on_interrupt as *const () as libc::sighandler_t);
    }
}

/// no scrolling region, back to the screen the shell was on
fn leave_screen() {
    use std::io::Write;
    let mut err = std::io::stderr();
    let _ = err.write_all(LEAVE);
    let _ = err.flush();
}

const LEAVE: &[u8] = b"\x1b[r\x1b[?1049l";

extern "C" fn on_interrupt(_: libc::c_int) {
    // only async-signal-safe calls: write and _exit
    unsafe {
        libc::write(2, LEAVE.as_ptr().cast(), LEAVE.len());
        libc::_exit(130);
    }
}
