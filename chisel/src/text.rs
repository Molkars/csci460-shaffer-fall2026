//! Small text helpers (port of notch `Text`/`BetterMath`).

pub fn repr_char(c: char) -> String {
    format!("'{}'", escape(c, '\''))
}

pub fn repr_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        out.push_str(&escape(c, '"'));
    }
    out.push('"');
    out
}

fn escape(c: char, quote: char) -> String {
    match c {
        '\\' => "\\\\".into(),
        '\n' => "\\n".into(),
        '\t' => "\\t".into(),
        '\r' => "\\r".into(),
        '\u{8}' => "\\b".into(),
        '\u{c}' => "\\f".into(),
        c if c == quote => format!("\\{c}"),
        // Java escapes the other quote kind too; keep both quotes escaped.
        '"' | '\'' => format!("\\{c}"),
        c if (c as u32) < 32 || (c as u32) > 0x7f => format!("\\u{{{:x}}}", c as u32),
        c => c.to_string(),
    }
}

/// Center `v` in `n` columns, biasing extra padding to the left.
pub fn center(n: usize, v: &str) -> String {
    let len = v.chars().count();
    if len >= n {
        return v.to_string();
    }
    let pad = n - len;
    let right = pad / 2;
    let left = pad - right;
    format!("{}{}{}", " ".repeat(left), v, " ".repeat(right))
}

pub fn align(n: usize, to: usize) -> usize {
    to * n.div_ceil(to)
}
