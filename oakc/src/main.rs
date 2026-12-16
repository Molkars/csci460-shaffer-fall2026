use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

use chisel::Source;

const USAGE: &str = "usage: oakc <input.oak> [--emit asm|bin] [-o <output>] [--map <file>]
  --emit asm   print ash assembly (default; to stdout unless -o is given)
  --emit bin   assemble to flat machine code, requires -o
  --map FILE   with --emit bin, also write a source map (see oakc::MAP_HEADER):
               text_end line, then `addr<TAB>file<TAB>line<TAB>fn` per statement
  --base ADDR  with --emit bin, load the program at ADDR (default 0x1000)
  --embed NAME=FILE  with --emit bin, embed FILE as `NAME static [N u8]` in .data
               (and `NAME_LEN const`); repeatable
  --import FILE  also compile FILE, sharing one namespace (repeatable)
  --no-core    don't implicitly import core.oak from the input's directory
  --deny-warnings  a warning fails the build";

fn main() -> ExitCode {
    let mut input = None;
    let mut output = None;
    let mut bin = false;
    let mut map = None;
    let mut core = true;
    let mut deny = false;
    let mut base = ash_asm::binary::CODEBASE;
    let mut embeds: Vec<(String, Vec<u8>)> = Vec::new();
    let mut extra: Vec<String> = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-o" => match args.next() {
                Some(p) => output = Some(p),
                None => return usage("`-o` needs a path"),
            },
            "--emit" => match args.next().as_deref() {
                Some("asm") => bin = false,
                Some("bin") => bin = true,
                _ => return usage("`--emit` takes `asm` or `bin`"),
            },
            "--map" => match args.next() {
                Some(p) => map = Some(p),
                None => return usage("`--map` needs a path"),
            },
            "--base" => match args.next().as_deref().map(parse_int) {
                Some(Some(n)) => base = n,
                _ => return usage("`--base` needs an address"),
            },
            "--embed" => {
                let Some((name, path)) = args.next().and_then(|a| {
                    a.split_once('=').map(|(n, p)| (n.to_string(), p.to_string()))
                }) else {
                    return usage("`--embed` needs NAME=FILE");
                };
                match fs::read(&path) {
                    Ok(b) => embeds.push((name, b)),
                    Err(e) => {
                        eprintln!("oakc: cannot read {path}: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            "--import" => match args.next() {
                Some(p) => extra.push(p),
                None => return usage("`--import` needs a path"),
            },
            "--no-core" => core = false,
            "--deny-warnings" => deny = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ if a.starts_with('-') => return usage(&format!("unknown option `{a}`")),
            _ if input.is_none() => input = Some(a),
            _ => return usage("only one input file is supported"),
        }
    }
    let Some(input) = input else {
        return usage("missing input file");
    };

    let text = match fs::read_to_string(&input) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("oakc: cannot read {input}: {e}");
            return ExitCode::FAILURE;
        }
    };

    // `core.oak` next to the input is imported automatically
    let mut imports = Vec::new();
    if let Some(found) = core.then(|| oakc::find_core(Path::new(&input))).flatten() {
        // diagnostics name it as it sits beside the input
        let core_path = Path::new(&input).with_file_name(oakc::CORE);
        match fs::read_to_string(&found) {
            Ok(t) => imports.push(Source::new(core_path.display().to_string(), &t)),
            Err(e) => {
                eprintln!("oakc: cannot read {}: {e}", found.display());
                return ExitCode::FAILURE;
            }
        }
    }

    for path in &extra {
        match fs::read_to_string(path) {
            Ok(t) => imports.push(Source::new(path.clone(), &t)),
            Err(e) => {
                eprintln!("oakc: cannot read {path}: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    if (base != ash_asm::binary::CODEBASE || !embeds.is_empty()) && (!bin || map.is_some()) {
        return usage("`--base` and `--embed` need `--emit bin` and no `--map`");
    }
    if map.is_some() && !bin {
        return usage("`--map` needs `--emit bin`");
    }
    if bin {
        let Some(path) = output else {
            return usage("`--emit bin` needs `-o <output>`");
        };
        let out = match &map {
            Some(_) => {
                let m = oakc::compile_bin_map(Source::new(input, &text), &imports);
                if let (Some(path), Some(text)) = (&map, &m.map)
                    && let Err(e) = fs::write(path, text)
                {
                    eprintln!("oakc: cannot write {path}: {e}");
                    return ExitCode::FAILURE;
                }
                m.bin
            }
            None => oakc::compile_bin_opts(Source::new(input, &text), &imports, base, &embeds),
        };
        for d in &out.diagnostics {
            eprintln!("{d}");
        }
        let Some(bytes) = out.bytes else {
            eprintln!("oakc: aborting, {} error(s)", errors(&out.diagnostics));
            return ExitCode::FAILURE;
        };
        if deny && out.diagnostics.iter().any(|d| d.is_warning()) {
            eprintln!("oakc: aborting, warnings are denied");
            return ExitCode::FAILURE;
        }
        if let Err(e) = fs::write(&path, bytes) {
            eprintln!("oakc: cannot write {path}: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    let out = oakc::compile_with(Source::new(input, &text), &imports);
    for d in &out.diagnostics {
        eprintln!("{d}");
    }
    let Some(asm) = out.asm else {
        eprintln!("oakc: aborting, {} error(s)", errors(&out.diagnostics));
        return ExitCode::FAILURE;
    };
    if deny && out.diagnostics.iter().any(|d| d.is_warning()) {
        eprintln!("oakc: aborting, warnings are denied");
        return ExitCode::FAILURE;
    }

    match output {
        Some(path) => {
            if let Err(e) = fs::write(&path, asm) {
                eprintln!("oakc: cannot write {path}: {e}");
                return ExitCode::FAILURE;
            }
        }
        None => print!("{asm}"),
    }
    ExitCode::SUCCESS
}

fn errors(ds: &[chisel::Diagnostic]) -> usize {
    ds.iter().filter(|d| !d.is_warning()).count()
}

fn usage(msg: &str) -> ExitCode {
    eprintln!("oakc: {msg}\n{USAGE}");
    ExitCode::from(2)
}

fn parse_int(s: &str) -> Option<u32> {
    match s.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(&h.replace('_', ""), 16).ok(),
        None => s.replace('_', "").parse().ok(),
    }
}
