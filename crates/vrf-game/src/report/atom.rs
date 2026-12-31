#![forbid(unsafe_code)]

//! Append the scalar values used by gameplay v1 directly into the report.
//! Floats and quoted strings keep the shared Display and escaping policies.
use std::fmt::Write;
use vrf_base::json::{Optional, Quoted, finite64};

pub(super) trait Atom {
    fn append(self, text: &mut String);
}

impl<T: Atom> Atom for Optional<T> {
    fn append(self, text: &mut String) {
        match self.0 {
            Some(value) => value.append(text),
            None => text.push_str("null"),
        }
    }
}

impl Atom for bool {
    fn append(self, text: &mut String) {
        text.push_str(if self { "true" } else { "false" });
    }
}

impl Atom for Quoted<'_> {
    fn append(self, text: &mut String) {
        write!(text, "{self}").unwrap();
    }
}

impl Atom for f64 {
    fn append(self, text: &mut String) {
        write!(text, "{}", finite64(self)).unwrap();
    }
}

macro_rules! unsigned {
    ($($ty:ty),+) => {
        $(impl Atom for $ty {
            fn append(self, text: &mut String) {
                digits(text, self as u64);
            }
        })+
    };
}
unsigned!(u8, u16, u32, u64, usize);

impl Atom for i32 {
    fn append(self, text: &mut String) {
        i64::from(self).append(text);
    }
}

impl Atom for i64 {
    fn append(self, text: &mut String) {
        if self < 0 {
            text.push('-');
        }
        digits(text, self.unsigned_abs());
    }
}

fn digits(text: &mut String, mut n: u64) {
    if n < 10 {
        text.push(char::from(b'0' + n as u8));
        return;
    }
    let mut buf = [0; 20]; // u64::MAX has 20 decimal digits.
    let mut start = buf.len();
    while n != 0 {
        start -= 1;
        buf[start] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    text.push_str(std::str::from_utf8(&buf[start..]).unwrap());
}
