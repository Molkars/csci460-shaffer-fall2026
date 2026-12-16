//! Tiny local HTTP server for the debugger UI. Binds to 127.0.0.1 only.

use std::sync::Mutex;

use serde_json::json;

use crate::debugger::{CONTINUE_CAP, Debugger};

const INDEX_HTML: &str = include_str!("debugger.html");

pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

fn json_reply(status: u16, v: serde_json::Value) -> Reply {
    Reply { status, content_type: "application/json", body: v.to_string() }
}

/// addresses are hex, with or without a `0x` prefix
pub fn parse_addr(s: &str) -> Option<u32> {
    let s = s.trim();
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u32::from_str_radix(&s.replace('_', ""), 16).ok()
}

fn query(q: &str, key: &str) -> Option<String> {
    let raw = q.split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?;
    Some(url_decode(raw))
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if b.get(i + 1..i + 3).is_some() => {
                match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// route one request. All emulator access goes through the mutex.
pub fn handle(dbg: &Mutex<Debugger>, method: &str, url: &str) -> Reply {
    let (path, q) = url.split_once('?').unwrap_or((url, ""));
    let mem = query(q, "mem").and_then(|v| parse_addr(&v)).unwrap_or(0);
    let rows = query(q, "rows").and_then(|r| r.parse::<usize>().ok()).unwrap_or(16).clamp(1, 256);
    let code = query(q, "code").and_then(|v| parse_addr(&v));
    let Ok(mut d) = dbg.lock() else {
        return json_reply(500, json!({"error": "debugger state poisoned"}));
    };
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            Reply { status: 200, content_type: "text/html; charset=utf-8", body: INDEX_HTML.into() }
        }
        ("GET", "/api/state") => json_reply(200, d.state_json_at(mem, rows, code)),
        ("GET", "/api/pages") => json_reply(200, d.pages_json()),
        ("POST", "/api/step") => {
            d.step();
            json_reply(200, d.state_json_at(mem, rows, code))
        }
        ("POST", "/api/continue") => {
            d.cont(CONTINUE_CAP);
            json_reply(200, d.state_json_at(mem, rows, code))
        }
        ("POST", "/api/stop") => {
            let Some(addr) = query(q, "addr").and_then(|v| parse_addr(&v)) else {
                return json_reply(400, json!({"error": "bad or missing addr (hex)"}));
            };
            d.toggle_stop(addr);
            json_reply(200, d.state_json_at(mem, rows, code))
        }
        ("POST", "/api/stepline") => {
            d.step_line(CONTINUE_CAP);
            json_reply(200, d.state_json_at(mem, rows, code))
        }
        ("GET", "/api/source") => {
            let Some(m) = &d.map else {
                return json_reply(404, json!({"error": "no source map loaded"}));
            };
            let Some(fi) = query(q, "file").and_then(|f| m.file_index(&f)) else {
                return json_reply(400, json!({"error": "unknown file"}));
            };
            let lines: Vec<_> = m.sources[fi]
                .iter()
                .enumerate()
                .map(|(i, t)| json!({"n": i + 1, "text": t, "code": m.has_code(fi, i + 1), "addrs": m.line_addrs(fi, i + 1)}))
                .collect();
            json_reply(200, json!({"file": m.files[fi], "lines": lines}))
        }
        ("POST", "/api/bp") if query(q, "line").is_some() => {
            let spec = query(q, "line").unwrap();
            d.note = None;
            let r = if query(q, "remove").is_some() {
                d.remove_line_bp(&spec)
            } else if query(q, "toggle").is_some() {
                d.toggle_line_bp(&spec).map(|_| ())
            } else {
                let enabled = query(q, "enabled").map(|v| matches!(v.as_str(), "1" | "true" | "on"));
                let ignore = query(q, "ignore").and_then(|v| v.parse::<u32>().ok());
                let cond = query(q, "cond");
                d.set_line_bp(&spec, enabled, cond.as_deref(), ignore)
            };
            match r {
                Ok(()) => json_reply(200, d.state_json_at(mem, rows, code)),
                Err(e) => json_reply(400, json!({"error": e})),
            }
        }
        ("POST", "/api/bp") => {
            let Some(addr) = query(q, "addr").and_then(|v| parse_addr(&v)) else {
                return json_reply(400, json!({"error": "bad or missing addr (hex)"}));
            };
            if query(q, "remove").is_some() {
                d.remove_bp(addr);
                return json_reply(200, d.state_json_at(mem, rows, code));
            }
            let enabled = query(q, "enabled").map(|v| matches!(v.as_str(), "1" | "true" | "on"));
            let ignore = match query(q, "ignore") {
                Some(v) if !v.is_empty() => match v.parse::<u32>() {
                    Ok(n) => Some(n),
                    Err(_) => return json_reply(400, json!({"error": "bad ignore count"})),
                },
                _ => None,
            };
            let cond = query(q, "cond");
            if let Err(e) = d.set_bp(addr, enabled, cond.as_deref(), ignore) {
                return json_reply(400, json!({"error": e}));
            }
            json_reply(200, d.state_json_at(mem, rows, code))
        }
        ("POST", "/api/watch") => {
            let Some(addr) = query(q, "addr").and_then(|v| parse_addr(&v)) else {
                return json_reply(400, json!({"error": "bad or missing addr (hex)"}));
            };
            if query(q, "remove").is_some() {
                d.remove_watch(addr);
            } else {
                let size = query(q, "size").and_then(|v| v.parse().ok()).unwrap_or(4);
                if let Err(e) = d.add_watch(addr, size) {
                    return json_reply(400, json!({"error": e}));
                }
            }
            json_reply(200, d.state_json_at(mem, rows, code))
        }
        _ => json_reply(404, json!({"error": "not found"})),
    }
}

/// serve forever on 127.0.0.1:port
pub fn serve(dbg: Debugger, port: u16) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = tiny_http::Server::http(("127.0.0.1", port))?;
    println!("ash debugger: http://127.0.0.1:{port}/  (ctrl-c to quit)");
    let dbg = Mutex::new(dbg);
    for req in server.incoming_requests() {
        let reply = handle(&dbg, req.method().as_str(), req.url());
        let header = tiny_http::Header::from_bytes("Content-Type", reply.content_type).unwrap();
        let resp = tiny_http::Response::from_string(reply.body)
            .with_status_code(reply.status)
            .with_header(header);
        let _ = req.respond(resp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Emulator;
    use ash_asm::ControlRegister::CFLAGS;
    use ash_asm::DataRegister::{D0, PC};
    use ash_asm::instructions::*;

    fn dbg() -> Mutex<Debugger> {
        let mut emu = Emulator::new(0x10000).unwrap();
        emu[PC] = 0x100;
        let mut bytes = Vec::new();
        for i in [InstructionData::MovImm32(MovImm32(D0, 1)), InstructionData::Ctlw(Ctlw(CFLAGS))] {
            i.encode(&mut bytes).unwrap();
        }
        emu.memory[0x100..0x100 + bytes.len()].copy_from_slice(&bytes);
        Mutex::new(Debugger::new(emu))
    }

    fn body(r: &Reply) -> serde_json::Value {
        serde_json::from_str(&r.body).unwrap()
    }

    #[test]
    fn api_flow() {
        let d = dbg();
        assert!(handle(&d, "GET", "/").body.contains("<html"));
        let r = handle(&d, "GET", "/api/state?mem=0x100&rows=2");
        assert_eq!(r.status, 200);
        assert_eq!(body(&r)["memory"]["rows"].as_array().unwrap().len(), 2);
        let r = handle(&d, "POST", "/api/stop?addr=106&mem=0");
        assert_eq!(body(&r)["stops"][0], 0x106);
        let r = handle(&d, "POST", "/api/step");
        assert_eq!(body(&r)["pc"], 0x106);
        let r = handle(&d, "POST", "/api/continue");
        assert_eq!(body(&r)["status"]["kind"], "halted");
        assert_eq!(handle(&d, "GET", "/api/pages").status, 200);
        assert_eq!(handle(&d, "POST", "/api/stop?addr=zz").status, 400);
        let r = handle(&d, "POST", "/api/bp?addr=100&cond=D0%20%3D%3D%205&ignore=2&enabled=0");
        let b = &body(&r)["breakpoints"][0];
        assert_eq!((b["cond"].as_str(), b["ignore"].as_u64(), b["enabled"].as_bool()), (Some("D0 == 5"), Some(2), Some(false)));
        assert_eq!(handle(&d, "POST", "/api/bp?addr=100&cond=bogus").status, 400);
        let r = handle(&d, "POST", "/api/watch?addr=200&size=2");
        assert_eq!(body(&r)["watches"][0]["size"], 2);
        assert_eq!(handle(&d, "POST", "/api/watch?addr=200&size=3").status, 400);
        let r = handle(&d, "POST", "/api/bp?addr=100&remove=1");
        assert_eq!(body(&r)["breakpoints"].as_array().unwrap().len(), 1); // only 0x106 left
        assert_eq!(handle(&d, "GET", "/nope").status, 404);
        // no map loaded
        assert_eq!(handle(&d, "POST", "/api/bp?line=t.oak:1").status, 400);
        assert_eq!(handle(&d, "GET", "/api/source?file=t.oak").status, 404);
        assert_eq!(handle(&d, "POST", "/api/stepline").status, 200);
    }

    #[test]
    fn line_api() {
        let d = dbg();
        let text = "oakmap 1\ntext_end\t0x108\n0x100\tt.oak\t2\tmain\n0x106\tt.oak\t4\tmain\n";
        d.lock().unwrap().map =
            Some(crate::srcmap::SourceMap::parse(text, |_| Some("a\nb\nc\nd\n".into())).unwrap());
        let r = handle(&d, "GET", "/api/source?file=t.oak");
        let b = body(&r);
        assert_eq!(b["lines"].as_array().unwrap().len(), 4);
        assert_eq!(b["lines"][2]["code"], false);
        let r = handle(&d, "POST", "/api/bp?line=t.oak:3&cond=D0%20%3D%3D%200&ignore=1");
        let v = body(&r);
        assert_eq!(v["breakpoints"][0]["line"]["line"], 4);
        assert_eq!(v["breakpoints"][0]["line"]["requested"], 3);
        assert_eq!(v["breakpoints"][0]["line"]["addrs"][0], 0x106);
        assert!(v["note"].as_str().unwrap().contains("snapped"));
        assert_eq!(handle(&d, "POST", "/api/bp?line=t.oak:9").status, 400);
        let r = handle(&d, "POST", "/api/stepline?code=106");
        assert_eq!(body(&r)["pc"], 0x106);
        assert_eq!(body(&r)["code"][0]["addr"].as_u64().unwrap() <= 0x106, true);
        let r = handle(&d, "POST", "/api/bp?line=t.oak:4&remove=1");
        assert!(body(&r)["breakpoints"].as_array().unwrap().is_empty());
    }

    #[test]
    fn addr_parsing() {
        assert_eq!(parse_addr("0x1F"), Some(31));
        assert_eq!(parse_addr("1f"), Some(31));
        assert_eq!(parse_addr(""), None);
    }
}
