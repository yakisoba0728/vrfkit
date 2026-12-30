#![forbid(unsafe_code)]

//! Ordered, explicitly selected report members. Only static keys are
//! accepted. Text values use vrf_base's ASCII JSON quoting policy.

use std::fmt::{Display, Write};
use vrf_base::json::{ascii, hex_digits};

// A short inspection normally needs no general-purpose formatting code.
// Write the common JSON atoms directly to avoid loading it on startup.
pub(super) fn unsigned(out: &mut String, mut value: u64) {
    // u64::MAX has 20 decimal digits. Emit at least one, including zero.
    let mut digits = [b'0'; 20];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] += (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.push_str(std::str::from_utf8(&digits[start..]).unwrap());
}

pub(super) fn signed(out: &mut String, value: i64) {
    if value < 0 {
        out.push('-');
    }
    unsigned(out, value.unsigned_abs());
}

pub(super) fn quoted(out: &mut String, text: &str) {
    // Let the shared policy handle every escape and non-ASCII scalar.
    if text
        .bytes()
        .any(|b| !(b' '..=b'~').contains(&b) || matches!(b, b'"' | b'\\'))
    {
        write!(out, "{}", ascii(text)).unwrap();
    } else {
        out.push('"');
        out.push_str(text);
        out.push('"');
    }
}

pub(super) fn hex(out: &mut String, bytes: &[u8]) {
    out.push('"');
    out.extend(hex_digits(bytes));
    out.push('"');
}

pub(super) struct Document {
    text: String,
    depth: usize,
}

impl Document {
    pub fn new(capacity: usize) -> Self {
        let mut text = String::with_capacity(capacity);
        text.push('{');
        Self { text, depth: 1 }
    }

    fn line(&mut self) {
        self.text.push('\n');
        for _ in 0..self.depth {
            self.text.push_str("  ");
        }
    }

    pub fn key(&mut self, name: &'static str) -> &mut String {
        if !self.text.ends_with('{') {
            self.text.push(',');
        }
        self.line();
        self.text.push('"');
        self.text.push_str(name);
        self.text.push_str("\": ");
        &mut self.text
    }

    pub fn add(&mut self, name: &'static str, value: impl Display) {
        write!(self.key(name), "{value}").unwrap();
    }

    pub fn uint(&mut self, name: &'static str, value: impl Into<u64>) {
        unsigned(self.key(name), value.into());
    }

    pub fn boolean(&mut self, name: &'static str, value: bool) {
        self.key(name)
            .push_str(if value { "true" } else { "false" });
    }

    pub fn optional<T>(
        &mut self,
        name: &'static str,
        value: Option<T>,
        write: impl FnOnce(&mut String, T),
    ) {
        let out = self.key(name);
        match value {
            Some(value) => write(out, value),
            None => out.push_str("null"),
        }
    }

    pub fn object(&mut self, name: &'static str, body: impl FnOnce(&mut Self)) {
        self.key(name).push('{');
        self.depth += 1;
        body(self);
        self.depth -= 1;
        self.line();
        self.text.push('}');
    }

    pub fn array<T>(&mut self, name: &'static str, values: &[T], item: impl Fn(&mut String, &T)) {
        self.key(name).push('[');
        if !values.is_empty() {
            self.depth += 1;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    self.text.push(',');
                }
                self.line();
                item(&mut self.text, value);
            }
            self.depth -= 1;
            self.line();
        }
        self.text.push(']');
    }

    pub fn finish(mut self) -> String {
        self.text.push_str("\n}\n");
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_text_and_extensions_follow_the_shared_json_policy() {
        let check = |text: &str| {
            let mut out = String::new();
            quoted(&mut out, text);
            assert_eq!(out, ascii(text).to_string());
        };
        check("");
        check("\u{2028}\u{10ffff}");
        for byte in 0..=127_u8 {
            check(&format!("start{}end", char::from(byte)));
        }
        let all: Vec<_> = (0..=255_u8).collect();
        for bytes in [None, Some(&[][..]), Some(&all[..])] {
            let mut actual = Document::new(32);
            actual.optional("bytes", bytes, hex);
            let mut expected = Document::new(32);
            expected.add(
                "bytes",
                vrf_base::json::Optional(bytes.map(vrf_base::json::Hex)),
            );
            assert_eq!(actual.finish(), expected.finish());
        }
    }

    #[test]
    fn integers_keep_every_digit_and_sign() {
        for n in [i64::MIN, -1, 0, 10, i32::MAX.into(), i64::MAX] {
            let mut text = String::new();
            signed(&mut text, n);
            assert_eq!(text, n.to_string());
        }
        for n in [0, 9, 10, 99, 100, u32::MAX.into(), u64::MAX] {
            let mut text = String::new();
            unsigned(&mut text, n);
            assert_eq!(text, n.to_string());
        }
    }
}
