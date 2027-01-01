//! Shared naming, escaping and line helpers used by both client languages.

use std::collections::BTreeSet;

pub(super) fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

/// A double-quoted literal safe in Python and TypeScript source.
pub(super) fn str_lit(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xFFFF {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push('?');
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Text shown in a README: no control characters, no backticks, bounded length.
pub(super) fn display_text(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().take(300) {
        if c.is_control() {
            out.push(' ');
        } else if c == '`' {
            out.push('\'');
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn pascal(s: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            if upper {
                out.push(c.to_ascii_uppercase());
                upper = false;
            } else {
                out.push(c);
            }
        } else {
            upper = true;
        }
    }
    if out.is_empty() {
        out.push_str("Value");
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

pub(super) fn type_name(hint: &str) -> String {
    let mut out: String = hint.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if out.is_empty() {
        out.push_str("Value");
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

fn safe_folder(host: &str) -> String {
    let mut name: String = host.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    while name.starts_with('.') {
        name.remove(0);
    }
    while name.ends_with('.') {
        name.pop();
    }
    if name.is_empty() {
        name.push_str("host");
    }
    if name.chars().count() > 80 {
        name = name.chars().take(80).collect();
        while name.ends_with('.') {
            name.pop();
        }
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        name.insert(0, '_');
    }
    name
}

pub(super) fn unique_folder(host: &str, used: &mut BTreeSet<String>) -> String {
    let base = safe_folder(host);
    let mut folder = base.clone();
    let mut n = 1u32;
    while !used.insert(folder.to_ascii_lowercase()) {
        n += 1;
        folder = format!("{base}_{n}");
    }
    folder
}
