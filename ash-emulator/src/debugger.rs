//! Debugger logic for `ash-emulator --debug`: stepping, stop addresses, page
//! walking and JSON state. No networking here, see `server.rs`.

use ash_asm::binary::Binary;
use ash_asm::instructions::InstructionData;
use ash_asm::{ControlRegister, DataRegister};
use ash_util::{Context, anyhow};
use serde_json::{Value, json};

use crate::srcmap::SourceMap;
use crate::{Access, Control, Emulator, PageBits};

/// instructions executed per `continue` before giving up (keeps the server responsive)
pub const CONTINUE_CAP: u64 = 5_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Ready,
    Halted,
    /// continue stopped on a breakpoint or watchpoint (message says which)
    Stopped(String),
    /// continue ran the whole step budget without stopping
    CapReached(u64),
    Error(String),
}

impl Status {
    fn to_json(&self) -> Value {
        match self {
            Status::Ready => json!({"kind": "ready", "text": "ready"}),
            Status::Halted => json!({"kind": "halted", "text": "machine halted"}),
            Status::Stopped(m) => json!({"kind": "stopped", "text": m}),
            Status::CapReached(n) => {
                json!({"kind": "running", "text": format!("still running after {n} steps (press continue again)")})
            }
            Status::Error(e) => json!({"kind": "error", "text": e}),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reg {
    Data(DataRegister),
    Ctl(ControlRegister),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

/// `REG op VALUE`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cond {
    reg: Reg,
    op: Op,
    value: u32,
    pub text: String,
}

fn parse_value(s: &str) -> Option<u32> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(&h.replace('_', ""), 16).ok(),
        None => s.parse().ok(),
    }
}

/// parse `REG op VALUE`, op in `== != <= >= < >`; VALUE is hex (0x..) or decimal
pub fn parse_cond(s: &str) -> Result<Cond, String> {
    const OPS: [(&str, Op); 6] = [
        ("==", Op::Eq),
        ("!=", Op::Ne),
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("<", Op::Lt),
        (">", Op::Gt),
    ];
    let (idx, tok, op) = OPS
        .iter()
        .filter_map(|&(t, o)| s.find(t).map(|i| (i, t, o)))
        .min_by_key(|&(i, t, _)| (i, usize::MAX - t.len()))
        .ok_or_else(|| format!("condition `{s}` needs an operator (== != < > <= >=)"))?;
    let name = s[..idx].trim();
    let reg = DataRegister::ALL
        .iter()
        .find(|r| r.name().eq_ignore_ascii_case(name))
        .map(|&r| Reg::Data(r))
        .or_else(|| {
            ControlRegister::ALL
                .iter()
                .find(|r| r.name().eq_ignore_ascii_case(name))
                .map(|&r| Reg::Ctl(r))
        })
        .ok_or_else(|| format!("unknown register `{name}`"))?;
    let vtxt = &s[idx + tok.len()..];
    let value = parse_value(vtxt).ok_or_else(|| format!("bad value `{}`", vtxt.trim()))?;
    Ok(Cond { reg, op, value, text: s.trim().to_string() })
}

impl Cond {
    fn eval(&self, emu: &Emulator) -> bool {
        let v = match self.reg {
            Reg::Data(r) => emu[r],
            Reg::Ctl(r) => emu[r],
        };
        match self.op {
            Op::Eq => v == self.value,
            Op::Ne => v != self.value,
            Op::Lt => v < self.value,
            Op::Gt => v > self.value,
            Op::Le => v <= self.value,
            Op::Ge => v >= self.value,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Target {
    Addr(u32),
    /// an oak source line, resolved to every address the line was compiled at
    Line { file: String, line: usize, requested: usize, addrs: Vec<u32> },
}

#[derive(Debug, Clone)]
pub struct Breakpoint {
    pub target: Target,
    pub enabled: bool,
    pub cond: Option<Cond>,
    /// ignore the first N hits (hits are arrivals where the condition held)
    pub ignore: u32,
    pub hits: u32,
}

impl Breakpoint {
    fn matches(&self, pc: u32) -> bool {
        match &self.target {
            Target::Addr(a) => *a == pc,
            Target::Line { addrs, .. } => addrs.contains(&pc),
        }
    }

    fn label(&self) -> Option<String> {
        match &self.target {
            Target::Addr(_) => None,
            Target::Line { file, line, .. } => Some(format!("{file}:{line}")),
        }
    }

    fn sort_key(&self) -> (u8, String, u32) {
        match &self.target {
            Target::Addr(a) => (0, String::new(), *a),
            Target::Line { file, line, .. } => (1, file.clone(), *line as u32),
        }
    }

    fn same_target(&self, other: &Target) -> bool {
        match (&self.target, other) {
            (Target::Addr(x), Target::Addr(y)) => x == y,
            (Target::Line { file: f, line: l, .. }, Target::Line { file: g, line: m, .. }) => {
                f == g && l == m
            }
            _ => false,
        }
    }
}

/// stop when the `size` bytes at physical `addr` change
#[derive(Debug, Clone)]
pub struct Watch {
    pub addr: u32,
    pub size: u32,
    pub value: Option<u32>,
}

pub struct Debugger {
    pub emu: Emulator,
    pub breakpoints: Vec<Breakpoint>,
    pub map: Option<SourceMap>,
    /// a note about the last breakpoint edit (e.g. a line snapped to the next with code)
    pub note: Option<String>,
    pub watches: Vec<Watch>,
    pub status: Status,
    /// the last interrupt that was dispatched, if any
    pub last_event: Option<String>,
    pub steps: u64,
}

/// one decoded instruction
pub struct Disasm {
    pub addr: u32,
    pub words: u32,
    pub raw: Vec<u16>,
    pub text: String,
    pub ok: bool,
}

impl Debugger {
    pub fn new(emu: Emulator) -> Self {
        Self {
            emu,
            breakpoints: Vec::new(),
            map: None,
            note: None,
            watches: Vec::new(),
            status: Status::Ready,
            last_event: None,
            steps: 0,
        }
    }

    /// build a debugger from an image on disk, as `main` does for a normal run
    pub fn from_image(path: &str) -> crate::Result<Self> {
        Self::from_image_map(path, None)
    }

    pub fn from_image_map(path: &str, map: Option<&str>) -> crate::Result<Self> {
        let mut emu = Emulator::new(1 << 30)?;
        let bytes = std::fs::read(path).with_context(|| format!("unable to read {path}"))?;
        let bin = Binary::decode(&bytes).with_context(|| format!("unable to decode {path}"))?;
        let entry = bin
            .load_into(&mut emu.memory)
            .with_context(|| format!("unable to load {path} into memory"))?;
        emu[DataRegister::PC] = entry;
        emu.write_word(4, bytes.len() as u32)?;
        let mut d = Self::new(emu);
        if let Some(m) = map {
            d.map = Some(SourceMap::from_file(m).map_err(|e| anyhow!("{e}"))?);
        }
        Ok(d)
    }

    /// execute exactly one instruction (mirrors `load_and_execute` without printing)
    pub fn step(&mut self) {
        if matches!(self.status, Status::Halted) {
            return;
        }
        let result = self.step_inner();
        let ok = result.is_ok();
        self.status = match result {
            Ok(()) => Status::Ready,
            Err(Control::Halt) => Status::Halted,
            Err(Control::Failure(e)) => {
                Status::Error(e.chain().rev().map(|e| e.to_string()).collect::<Vec<_>>().join(": "))
            }
            Err(other) => Status::Error(other.to_string()),
        };
        if ok {
            if let Some(msg) = self.check_watches() {
                self.status = Status::Stopped(msg);
            }
        }
    }

    fn read_watch(&self, addr: u32, size: u32) -> Option<u32> {
        let a = addr as usize;
        let b = self.emu.memory.get(a..a.checked_add(size as usize)?)?;
        Some(b.iter().rev().fold(0u32, |v, &x| (v << 8) | x as u32))
    }

    /// compare every watch against memory, updating the stored value
    fn check_watches(&mut self) -> Option<String> {
        let mut msg = None;
        for i in 0..self.watches.len() {
            let (addr, size, old) = (self.watches[i].addr, self.watches[i].size, self.watches[i].value);
            let new = self.read_watch(addr, size);
            if new != old {
                self.watches[i].value = new;
                if msg.is_none() {
                    let f = |v: Option<u32>| v.map_or("??".to_string(), |v| format!("{v:#x}"));
                    msg = Some(format!("watch {addr:#x} changed {}->{}", f(old), f(new)));
                }
            }
        }
        msg
    }

    /// PC just arrived somewhere: does an enabled breakpoint here fire?
    fn check_breakpoints(&mut self) -> Option<String> {
        let pc = self.emu[DataRegister::PC];
        let mut fire = false;
        let mut label = None;
        for i in 0..self.breakpoints.len() {
            let bp = &self.breakpoints[i];
            if !bp.enabled || !bp.matches(pc) || !bp.cond.as_ref().is_none_or(|c| c.eval(&self.emu)) {
                continue;
            }
            let bp = &mut self.breakpoints[i];
            bp.hits += 1;
            if bp.hits > bp.ignore {
                fire = true;
                label = label.or(bp.label());
            }
        }
        fire.then(|| match label {
            Some(l) => format!("breakpoint at {pc:#x} ({l})"),
            None => format!("breakpoint at {pc:#x}"),
        })
    }

    /// add a watch (replacing one at the same address); size is 1, 2 or 4
    pub fn add_watch(&mut self, addr: u32, size: u32) -> Result<(), String> {
        if !matches!(size, 1 | 2 | 4) {
            return Err("size must be 1, 2 or 4".into());
        }
        self.watches.retain(|w| w.addr != addr);
        let value = self.read_watch(addr, size);
        self.watches.push(Watch { addr, size, value });
        self.watches.sort_by_key(|w| w.addr);
        Ok(())
    }

    pub fn remove_watch(&mut self, addr: u32) {
        self.watches.retain(|w| w.addr != addr);
    }

    /// create or update a breakpoint. `cond` of `Some("")` clears the condition.
    pub fn set_bp(
        &mut self,
        addr: u32,
        enabled: Option<bool>,
        cond: Option<&str>,
        ignore: Option<u32>,
    ) -> Result<(), String> {
        self.upsert(Target::Addr(addr), enabled, cond, ignore)
    }

    fn upsert(
        &mut self,
        target: Target,
        enabled: Option<bool>,
        cond: Option<&str>,
        ignore: Option<u32>,
    ) -> Result<(), String> {
        let cond = match cond {
            Some(c) if !c.trim().is_empty() => Some(Some(parse_cond(c)?)),
            Some(_) => Some(None),
            None => None,
        };
        if !self.breakpoints.iter().any(|b| b.same_target(&target)) {
            self.breakpoints.push(Breakpoint { target: target.clone(), enabled: true, cond: None, ignore: 0, hits: 0 });
            self.breakpoints.sort_by_key(|b| b.sort_key());
        }
        let bp = self.breakpoints.iter_mut().find(|b| b.same_target(&target)).unwrap();
        if let Some(e) = enabled {
            bp.enabled = e;
        }
        if let Some(c) = cond {
            bp.cond = c;
        }
        if let Some(n) = ignore {
            bp.ignore = n;
            bp.hits = 0;
        }
        Ok(())
    }

    pub fn remove_bp(&mut self, addr: u32) {
        self.breakpoints.retain(|b| !b.same_target(&Target::Addr(addr)));
    }

    /// resolve `file:line` against the map: (file, snapped line, addresses)
    fn resolve_line(&mut self, spec: &str) -> Result<(String, usize, usize, Vec<u32>), String> {
        let map = self.map.as_ref().ok_or("no source map loaded (start with --map FILE)")?;
        let (file, line) = spec.rsplit_once(':').ok_or("line must be FILE:LINE")?;
        let line: usize = line.trim().parse().map_err(|_| "bad line number")?;
        let fi = map.file_index(file).ok_or_else(|| format!("`{file}` is not in the source map"))?;
        let snapped = map
            .snap(fi, line)
            .ok_or_else(|| format!("{file}:{line} has no code, and no later line does"))?;
        let addrs = map.line_addrs(fi, snapped);
        self.note = (snapped != line).then(|| format!("{file}:{line} has no code, snapped to line {snapped}"));
        Ok((file.to_string(), snapped, line, addrs))
    }

    /// create or update a breakpoint on an oak source line (`FILE:LINE`); a line
    /// without code snaps to the next one that has code
    pub fn set_line_bp(
        &mut self,
        spec: &str,
        enabled: Option<bool>,
        cond: Option<&str>,
        ignore: Option<u32>,
    ) -> Result<(), String> {
        let (file, line, requested, addrs) = self.resolve_line(spec)?;
        self.upsert(Target::Line { file, line, requested, addrs }, enabled, cond, ignore)
    }

    pub fn remove_line_bp(&mut self, spec: &str) -> Result<(), String> {
        let (file, line, requested, addrs) = self.resolve_line(spec)?;
        let t = Target::Line { file, line, requested, addrs };
        self.breakpoints.retain(|b| !b.same_target(&t));
        Ok(())
    }

    /// add the line breakpoint, or remove it if one exists; true when it now exists
    pub fn toggle_line_bp(&mut self, spec: &str) -> Result<bool, String> {
        let (file, line, requested, addrs) = self.resolve_line(spec)?;
        let t = Target::Line { file, line, requested, addrs };
        if self.breakpoints.iter().any(|b| b.same_target(&t)) {
            self.breakpoints.retain(|b| !b.same_target(&t));
            Ok(false)
        } else {
            self.upsert(t, None, None, None)?;
            Ok(true)
        }
    }

    /// the breakpoints that fire at `addr`
    fn bps_at(&self, addr: u32) -> impl Iterator<Item = &Breakpoint> {
        self.breakpoints.iter().filter(move |b| b.matches(addr))
    }

    /// execute until the mapped source line changes (or a breakpoint, watch,
    /// halt or error); without a map, or when PC is unmapped, one instruction
    pub fn step_line(&mut self, cap: u64) {
        let here = |d: &Self| {
            d.map
                .as_ref()
                .and_then(|m| m.lookup(d.emu[DataRegister::PC]).map(|e| (e.file, e.line)))
        };
        let start = here(self);
        self.step();
        let Some(start) = start else { return };
        for _ in 0..cap {
            if !matches!(self.status, Status::Ready) {
                return;
            }
            if let Some(msg) = self.check_breakpoints() {
                self.status = Status::Stopped(msg);
                return;
            }
            if here(self).is_some_and(|h| h != start) {
                return;
            }
            self.step();
        }
        self.status = Status::CapReached(cap);
    }

    fn step_inner(&mut self) -> crate::Result<()> {
        use DataRegister::{DR, IR, PC};
        self.steps += 1;
        let result = self.emu.load().and_then(|_| {
            let ir = self.emu[IR] as u16;
            let d0 = (self.emu[DR] & 0xFFFF) as u16;
            let d1 = (self.emu[DR] >> 16) as u16;
            let insn = InstructionData::decode(ir, d0, d1)
                .map_err(|e| anyhow!("unable to decode instruction at {:#x}: {e}", self.emu[PC]))?;
            if insn.size() > 1 {
                self.emu.translate(self.emu[PC] + 2, Access::Read)?;
            }
            self.emu.execute_instruction(insn)?;
            Ok(insn)
        });
        match result {
            Ok(insn) => {
                self.emu[PC] += 2 * insn.size();
                Ok(())
            }
            Err(Control::Interrupt) => {
                let irno = self.emu[ControlRegister::CR];
                let cvt = self.emu[ControlRegister::CVT];
                if !cvt.is_multiple_of(4) {
                    return Err(anyhow!("CVT misaligned").into());
                }
                if cvt == 0 {
                    return Err(anyhow!("CVT unset").into());
                }
                self.emu[PC] = self.emu.read_word(cvt + 4 * irno)?;
                self.emu[ControlRegister::CPR] = 1;
                self.last_event = Some(format!("interrupt {irno:#x} -> handler {:#x}", self.emu[PC]));
                Ok(())
            }
            Err(Control::Jump(addr)) => {
                if !addr.is_multiple_of(2) {
                    return Err(anyhow!("jump to non-aligned address {addr:#x}").into());
                }
                self.emu[PC] = addr;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// run until halt, a stop address, an error, or `cap` steps
    pub fn cont(&mut self, cap: u64) {
        if matches!(self.status, Status::Halted) {
            return;
        }
        for _ in 0..cap {
            self.step();
            if !matches!(self.status, Status::Ready) {
                return;
            }
            if let Some(msg) = self.check_breakpoints() {
                self.status = Status::Stopped(msg);
                return;
            }
        }
        self.status = Status::CapReached(cap);
    }

    /// toggle a breakpoint's existence; returns true when it now exists
    pub fn toggle_stop(&mut self, addr: u32) -> bool {
        if self.breakpoints.iter().any(|b| b.same_target(&Target::Addr(addr))) {
            self.remove_bp(addr);
            false
        } else {
            let _ = self.set_bp(addr, None, None, None);
            true
        }
    }

    pub fn paging_on(&self) -> bool {
        matches!(self.emu[ControlRegister::CPR], 1 | 2)
    }

    /// decode the instruction at virtual address `addr` without touching state
    pub fn disasm_at(&self, addr: u32) -> Disasm {
        let bad = |text: String| Disasm { addr, words: 1, raw: vec![], text, ok: false };
        if !addr.is_multiple_of(2) {
            return bad("<misaligned>".into());
        }
        let half = |a: u32| -> Option<u16> {
            let p = self.emu.try_translate(a, Access::Read).ok()?;
            self.emu.read_half(p).ok()
        };
        let Some(ir) = half(addr) else {
            return bad("<unmapped>".into());
        };
        let d0 = half(addr.wrapping_add(2)).unwrap_or(0);
        let d1 = half(addr.wrapping_add(4)).unwrap_or(0);
        match InstructionData::decode(ir, d0, d1) {
            Ok(insn) => {
                let words = insn.size().max(1);
                let all = [ir, d0, d1];
                Disasm {
                    addr,
                    words,
                    raw: all[..(words as usize).min(3)].to_vec(),
                    text: format!("{insn:?}"),
                    ok: true,
                }
            }
            Err(_) => Disasm { addr, words: 1, raw: vec![ir], text: format!(".word {ir:#06x}"), ok: false },
        }
    }

    /// `before` lines ending exactly at `pc` (found by trial decode), then `after` from pc
    pub fn disasm_around(&self, pc: u32, before: usize, after: usize) -> Vec<Disasm> {
        let mut out = Vec::new();
        // find the earliest start (within 2*before words) whose linear decode lands on pc
        'search: for back in (1..=(2 * before as u32 * 3)).rev() {
            let Some(start) = pc.checked_sub(2 * back) else { continue };
            let mut a = start;
            let mut lines = Vec::new();
            while a < pc {
                let d = self.disasm_at(a);
                if !d.ok && d.raw.is_empty() {
                    continue 'search;
                }
                a += 2 * d.words;
                lines.push(d);
            }
            if a == pc {
                let skip = lines.len().saturating_sub(before);
                out = lines.into_iter().skip(skip).collect();
                break;
            }
        }
        let mut a = pc;
        for _ in 0..after {
            let d = self.disasm_at(a);
            let next = a.checked_add(2 * d.words);
            out.push(d);
            match next {
                Some(n) => a = n,
                None => break,
            }
        }
        out
    }

    /// hex dump rows of 16 bytes of physical memory starting at `addr` (rounded down)
    pub fn memory_rows(&self, addr: u32, rows: usize) -> Vec<Value> {
        let base = addr & !0xF;
        (0..rows as u32)
            .filter_map(|r| base.checked_add(r * 16))
            .map(|a| {
                let bytes: Vec<Value> = (0..16u32)
                    .map(|i| match a.checked_add(i).and_then(|x| self.emu.memory.get(x as usize)) {
                        Some(b) => json!(b),
                        None => Value::Null,
                    })
                    .collect();
                let ascii: String = bytes
                    .iter()
                    .map(|b| match b.as_u64() {
                        Some(b @ 0x20..=0x7e) => b as u8 as char,
                        Some(_) => '.',
                        None => ' ',
                    })
                    .collect();
                json!({"addr": a, "bytes": bytes, "ascii": ascii})
            })
            .collect()
    }

    pub fn state_json(&self, mem_addr: u32, mem_rows: usize) -> Value {
        self.state_json_at(mem_addr, mem_rows, None)
    }

    /// `code_at`: centre the disassembly there instead of on PC
    pub fn state_json_at(&self, mem_addr: u32, mem_rows: usize, code_at: Option<u32>) -> Value {
        let pc = self.emu[DataRegister::PC];
        let src_of = |addr: u32| {
            let m = self.map.as_ref()?;
            let e = m.lookup(addr)?;
            Some(json!({"file": m.files[e.file], "line": e.line, "fn": e.func}))
        };
        let regs: Vec<Value> = DataRegister::ALL
            .iter()
            .map(|&r| json!({"name": r.name(), "value": self.emu[r]}))
            .collect();
        let ctl: Vec<Value> = ControlRegister::ALL
            .iter()
            .map(|&r| json!({"name": r.name(), "value": self.emu[r]}))
            .collect();
        let code: Vec<Value> = self
            .disasm_around(code_at.unwrap_or(pc), 6, 16)
            .iter()
            .map(|d| {
                json!({
                    "addr": d.addr, "raw": d.raw, "text": d.text, "ok": d.ok,
                    "pc": d.addr == pc, "stop": self.bps_at(d.addr).next().is_some(),
                    "bp_enabled": self.bps_at(d.addr).any(|b| b.enabled),
                    "src": src_of(d.addr),
                })
            })
            .collect();
        let flags = self.emu[DataRegister::FLAGS];
        let cflags = self.emu[ControlRegister::CFLAGS];
        let cpr = self.emu[ControlRegister::CPR];
        json!({
            "status": self.status.to_json(),
            "last_event": self.last_event,
            "steps": self.steps,
            "pc": pc,
            "registers": regs,
            "control": ctl,
            "flags": {"carry": flags & 1 != 0, "cond": flags & 2 != 0,
                      "halt": cflags & 1 != 0, "interrupts_disabled": cflags & 2 != 0},
            "mode": match cpr { 0 => "boot", 1 => "kernel", 2 => "user", _ => "invalid" },
            "paging": self.paging_on(),
            "code": code,
            "source": self.map.as_ref().map(|m| json!({
                "files": m.files, "pc": src_of(pc),
            })),
            "note": self.note,
            "stops": self.breakpoints.iter().filter(|b| b.enabled).flat_map(|b| match &b.target {
                Target::Addr(a) => vec![*a],
                Target::Line { addrs, .. } => addrs.clone(),
            }).collect::<Vec<_>>(),
            "breakpoints": self.breakpoints.iter().map(|b| json!({
                "addr": match &b.target { Target::Addr(a) => json!(a), Target::Line { addrs, .. } => json!(addrs.first()) },
                "line": match &b.target {
                    Target::Addr(_) => Value::Null,
                    Target::Line { file, line, requested, addrs } =>
                        json!({"file": file, "line": line, "requested": requested, "addrs": addrs}),
                },
                "enabled": b.enabled, "hits": b.hits, "ignore": b.ignore,
                "cond": b.cond.as_ref().map(|c| c.text.clone()),
            })).collect::<Vec<_>>(),
            "watches": self.watches.iter().map(|w| json!({
                "addr": w.addr, "size": w.size, "value": w.value,
            })).collect::<Vec<_>>(),
            "memory": {"addr": mem_addr & !0xF, "rows": self.memory_rows(mem_addr, mem_rows),
                       "size": self.emu.memory.len(), "physical": true},
        })
    }

    pub fn pages_json(&self) -> Value {
        let walk = walk_pages(&self.emu);
        json!({
            "enabled": walk.enabled,
            "cdir": self.emu[ControlRegister::CDIR],
            "cpr": self.emu[ControlRegister::CPR],
            "ranges": walk.ranges.iter().take(5000).map(|r| json!({
                "vstart": r.vstart, "vend": r.vend, "pstart": r.pstart,
                "pages": r.pages(), "present": true, "writable": r.writable, "user": r.user,
                "identity": r.vstart == r.pstart,
            })).collect::<Vec<_>>(),
            "truncated": walk.ranges.len() > 5000,
            "total_ranges": walk.ranges.len(),
            "errors": walk.errors,
        })
    }
}

/// a run of present pages that map contiguously, with identical flags.
/// `vend` is exclusive and a u64 so the last page of the address space fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRange {
    pub vstart: u32,
    pub vend: u64,
    pub pstart: u32,
    pub writable: bool,
    pub user: bool,
}

impl PageRange {
    pub fn pages(&self) -> u64 {
        (self.vend - self.vstart as u64) >> 12
    }
}

pub struct PageWalk {
    pub enabled: bool,
    pub ranges: Vec<PageRange>,
    pub errors: Vec<String>,
}

/// walk the page directory in CDIR. Reads memory only; never mutates the emulator.
/// Mirrors `try_translate`: the user bit must be set in both levels, the write bit
/// is taken from the page entry.
pub fn walk_pages(emu: &Emulator) -> PageWalk {
    let mut walk = PageWalk { enabled: false, ranges: vec![], errors: vec![] };
    if !matches!(emu[ControlRegister::CPR], 1 | 2) {
        return walk;
    }
    walk.enabled = true;
    let dir = emu[ControlRegister::CDIR];
    if !dir.is_multiple_of(4) {
        walk.errors.push(format!("page directory {dir:#x} is misaligned"));
        return walk;
    }
    let present = PageBits::PresentBit as u32;
    let top20 = PageBits::Top20 as u32;
    for i1 in 0..1024u32 {
        let dir_entry = match dir.checked_add(4 * i1).map(|a| emu.read_word(a)) {
            Some(Ok(e)) => e,
            _ => {
                walk.errors.push(format!("page directory entry {i1} is outside memory"));
                break;
            }
        };
        if dir_entry & present == 0 {
            continue;
        }
        let dir_user = dir_entry & PageBits::UserAccBit as u32 != 0;
        let table = dir_entry & top20;
        for i2 in 0..1024u32 {
            let Ok(entry) = emu.read_word(table | (4 * i2)) else {
                walk.errors.push(format!("page table for directory entry {i1} ({table:#x}) is outside memory"));
                break;
            };
            if entry & present == 0 {
                continue;
            }
            let vpage = (i1 << 22) | (i2 << 12);
            let range = PageRange {
                vstart: vpage,
                vend: vpage as u64 + 0x1000,
                pstart: entry & top20,
                writable: entry & PageBits::WriteBit as u32 != 0,
                user: dir_user && entry & PageBits::UserAccBit as u32 != 0,
            };
            match walk.ranges.last_mut() {
                Some(last)
                    if last.vend == vpage as u64
                        && last.pstart as u64 + (last.vend - last.vstart as u64) == range.pstart as u64
                        && last.writable == range.writable
                        && last.user == range.user =>
                {
                    last.vend = range.vend;
                }
                _ => walk.ranges.push(range),
            }
        }
    }
    walk
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_asm::ControlRegister::{CFLAGS, CPR, CDIR};
    use ash_asm::DataRegister::{D0, D1, PC};
    use ash_asm::instructions::*;
    use InstructionData as I;

    fn load(emu: &mut Emulator, at: u32, prog: &[I]) {
        let mut bytes = Vec::new();
        for insn in prog {
            insn.encode(&mut bytes).unwrap();
        }
        emu.memory[at as usize..at as usize + bytes.len()].copy_from_slice(&bytes);
    }

    fn dbg() -> Debugger {
        let mut emu = Emulator::new(0x20000).unwrap();
        emu[PC] = 0x100;
        // d1 = 1; d1 = 2; d1 = 3; halt
        load(
            &mut emu,
            0x100,
            &[
                I::MovImm32(MovImm32(D1, 1)),
                I::MovImm32(MovImm32(D1, 2)),
                I::MovImm32(MovImm32(D1, 3)),
                I::MovImm32(MovImm32(D0, 1)),
                I::Ctlw(Ctlw(CFLAGS)),
            ],
        );
        Debugger::new(emu)
    }

    #[test]
    fn step_advances_one_instruction() {
        let mut d = dbg();
        d.step();
        assert_eq!(d.status, Status::Ready);
        assert_eq!(d.emu[D1], 1);
        assert_eq!(d.emu[PC], 0x100 + 2 * 3); // MovImm32 is 3 words
    }

    #[test]
    fn continue_runs_to_halt() {
        let mut d = dbg();
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        assert_eq!(d.emu[D1], 3);
    }

    #[test]
    fn continue_stops_at_address_and_resumes() {
        let mut d = dbg();
        assert!(d.toggle_stop(0x100 + 12));
        d.cont(100);
        assert_eq!(d.status, Status::Stopped("breakpoint at 0x10c".into()));
        assert_eq!(d.emu[D1], 2);
        // continuing from the stop address does not stop on it again immediately
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        assert!(!d.toggle_stop(0x10c));
        assert!(d.breakpoints.is_empty());
    }

    #[test]
    fn conditions_parse_and_eval() {
        let mut d = dbg();
        // break at 0x10c (after d1 = 1, d1 = 2 ... pc 0x10c is the 3rd insn) only when d1 == 2
        d.set_bp(0x10c, None, Some("D1 == 2"), None).unwrap();
        d.cont(100);
        assert_eq!(d.status, Status::Stopped("breakpoint at 0x10c".into()));
        assert!(parse_cond("d1 >= 0x10").is_ok());
        assert!(parse_cond("CPR != 3").is_ok());
        assert!(parse_cond("nope == 1").is_err());
        assert!(parse_cond("D1 = 1").is_err());
        assert!(parse_cond("D1 < abc").is_err());
        // false condition never fires
        let mut d = dbg();
        d.set_bp(0x10c, None, Some("D1 == 99"), None).unwrap();
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        assert_eq!(d.breakpoints[0].hits, 0);
    }

    #[test]
    fn disabled_and_ignore_count() {
        let mut d = dbg();
        d.set_bp(0x10c, Some(false), None, None).unwrap();
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        assert_eq!(d.breakpoints[0].hits, 0);
        // ignore the first hit: this bp is reached once, so it never fires but counts
        let mut d = dbg();
        d.set_bp(0x10c, None, None, Some(1)).unwrap();
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        assert_eq!(d.breakpoints[0].hits, 1);
    }

    #[test]
    fn step_off_breakpoint_and_watch() {
        let mut d = dbg();
        d.set_bp(0x100, None, None, None).unwrap();
        // starting on a breakpoint: continue does not re-trigger it
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        // watch the word at 0x300 which a program store would change
        let mut d = dbg();
        d.add_watch(0x300, 4).unwrap();
        d.emu.memory[0x300] = 7; // external change shows up on the next step
        d.step();
        assert_eq!(d.status, Status::Stopped("watch 0x300 changed 0x0->0x7".into()));
        d.step();
        assert_eq!(d.status, Status::Ready);
        d.remove_watch(0x300);
        assert!(d.watches.is_empty());
        assert!(d.add_watch(0, 3).is_err());
    }

    fn mapped() -> Debugger {
        // 0x100 L1, 0x106 L2, 0x10c L4, 0x112 L4 (two addresses), 0x118 L5
        let text = "oakmap 1\ntext_end\t0x11a\n0x100\tt.oak\t1\tmain\n0x106\tt.oak\t2\tmain\n0x10c\tt.oak\t4\tmain\n0x112\tt.oak\t4\tmain\n0x118\tt.oak\t5\tmain\n";
        let mut d = dbg();
        d.map = Some(SourceMap::parse(text, |_| Some("a\nb\nc\nd\ne\n".into())).unwrap());
        d
    }

    #[test]
    fn line_breakpoint_resolves_to_all_addresses_and_fires() {
        let mut d = mapped();
        d.set_line_bp("t.oak:4", None, None, None).unwrap();
        let Target::Line { addrs, .. } = &d.breakpoints[0].target else { panic!() };
        assert_eq!(addrs, &vec![0x10c, 0x112]);
        d.cont(100);
        assert_eq!(d.status, Status::Stopped("breakpoint at 0x10c (t.oak:4)".into()));
        d.cont(100);
        assert_eq!(d.status, Status::Stopped("breakpoint at 0x112 (t.oak:4)".into()));
        assert_eq!(d.breakpoints[0].hits, 2);
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
    }

    #[test]
    fn line_breakpoint_snaps_and_has_options() {
        let mut d = mapped();
        d.set_line_bp("t.oak:3", None, Some("D1 == 2"), None).unwrap();
        assert!(d.note.as_deref().unwrap().contains("snapped to line 4"));
        let Target::Line { line, requested, .. } = &d.breakpoints[0].target else { panic!() };
        assert_eq!((*line, *requested), (4, 3));
        // same line again (by the snapped number) is the same breakpoint
        d.set_line_bp("t.oak:4", Some(true), None, None).unwrap();
        assert_eq!(d.breakpoints.len(), 1);
        d.cont(100);
        assert_eq!(d.status, Status::Stopped("breakpoint at 0x10c (t.oak:4)".into()));
        assert!(d.set_line_bp("t.oak:9", None, None, None).is_err());
        assert!(d.set_line_bp("x.oak:1", None, None, None).is_err());
        // disabled and toggling
        d.set_line_bp("t.oak:4", Some(false), None, None).unwrap();
        d.cont(100);
        assert_eq!(d.status, Status::Halted);
        assert!(!d.toggle_line_bp("t.oak:4").unwrap());
        assert!(d.breakpoints.is_empty());
        assert!(d.toggle_line_bp("t.oak:4").unwrap());
        d.remove_line_bp("t.oak:4").unwrap();
        assert!(d.breakpoints.is_empty());
    }

    #[test]
    fn step_line_runs_to_the_next_mapped_line() {
        let mut d = mapped();
        d.step_line(100);
        assert_eq!(d.emu[PC], 0x106);
        d.step_line(100);
        assert_eq!(d.emu[PC], 0x10c);
        d.step_line(100);
        // line 4 spans two addresses: stepping continues to line 5
        assert_eq!(d.emu[PC], 0x118);
        d.step_line(100);
        assert_eq!(d.status, Status::Halted);
        // json: pc maps to a line, gutter flags, unmapped pc is graceful
        let mut d = mapped();
        d.set_line_bp("t.oak:4", None, None, None).unwrap();
        let v = d.state_json(0, 1);
        assert_eq!(v["source"]["pc"]["line"], 1);
        let l = v["code"].as_array().unwrap().iter().find(|l| l["addr"] == 0x112).unwrap();
        assert_eq!((l["stop"].as_bool(), l["src"]["line"].as_u64()), (Some(true), Some(4)));
        d.emu[PC] = 0x7fff_fff0;
        let v = d.state_json(0, 1);
        assert!(v["source"]["pc"].is_null());
        d.step_line(10); // unmapped: a plain step, no panic
    }

    #[test]
    fn continue_cap_and_errors() {
        let mut d = dbg();
        d.cont(2);
        assert_eq!(d.status, Status::CapReached(2));
        // garbage / unmapped pc is reported, not a panic
        d.emu[PC] = 0x7fff_fff0;
        d.step();
        assert!(matches!(d.status, Status::Error(_)), "{:?}", d.status);
        let _ = d.state_json(0, 4);
    }

    #[test]
    fn disasm_marks_pc_and_handles_unmapped() {
        let mut d = dbg();
        let v = d.state_json(0x100, 2);
        let code = v["code"].as_array().unwrap();
        assert!(code.iter().any(|l| l["pc"] == true && l["addr"] == 0x100));
        d.emu[PC] = 0x7fff_fff0;
        let v = d.state_json(0x100, 2);
        assert_eq!(v["code"][0]["text"], "<unmapped>");
    }

    /// directory at 0x1000, tables at 0x2000 and 0x3000
    fn paged() -> Emulator {
        let mut emu = Emulator::new(0x10000).unwrap();
        emu[CPR] = 1;
        emu[CDIR] = 0x1000;
        emu.write_word(0x1000, 0x2000 | 0b101).unwrap(); // dir 0: present, user
        emu.write_word(0x1004, 0x3000 | 0b001).unwrap(); // dir 1: present, kernel
        // dir 0: pages 0,1,2 identity rw user; page 3 unmapped; page 4 -> 0x9000 ro user
        for p in 0..3u32 {
            emu.write_word(0x2000 + 4 * p, (p << 12) | 0b111).unwrap();
        }
        emu.write_word(0x2000 + 16, 0x9000 | 0b101).unwrap();
        // dir 1: pages 0,1 -> 0x5000, 0x6000 (contiguous), page 2 -> 0x8000 (gap)
        emu.write_word(0x3000, 0x5000 | 0b011).unwrap();
        emu.write_word(0x3004, 0x6000 | 0b011).unwrap();
        emu.write_word(0x3008, 0x8000 | 0b011).unwrap();
        emu
    }

    #[test]
    fn page_walk_coalesces() {
        let emu = paged();
        let w = walk_pages(&emu);
        assert!(w.enabled);
        assert!(w.errors.is_empty(), "{:?}", w.errors);
        let r = &w.ranges;
        assert_eq!(r.len(), 4, "{r:?}");
        assert_eq!(r[0], PageRange { vstart: 0, vend: 0x3000, pstart: 0, writable: true, user: true });
        assert_eq!(r[1], PageRange { vstart: 0x4000, vend: 0x5000, pstart: 0x9000, writable: false, user: true });
        // kernel-only dir entry: user is false even though page bit 2 is clear anyway
        assert_eq!(r[2], PageRange { vstart: 0x40_0000, vend: 0x40_2000, pstart: 0x5000, writable: true, user: false });
        assert_eq!(r[3].pstart, 0x8000);
        assert_eq!(r[0].pages(), 3);
    }

    #[test]
    fn page_walk_off_and_readonly() {
        let mut emu = paged();
        emu[CPR] = 0;
        assert!(!walk_pages(&emu).enabled);
        emu[CPR] = 2;
        let before = emu.memory.clone();
        let _ = walk_pages(&emu);
        assert_eq!(before, emu.memory);
        let d = Debugger::new(emu);
        assert_eq!(d.pages_json()["ranges"].as_array().unwrap().len(), 4);
    }
}
