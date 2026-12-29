//! The coverage pass asks which checksums are plausible for a label even
//! when the live checksum is absent. The result is diagnostic only.

use super::{ROOTS, SIGNATURES};

type Entry = (&'static str, u32);

const COUNT: usize = {
    let mut total = ROOTS.len();
    let mut i = 0;
    while i < SIGNATURES.len() {
        if !SIGNATURES[i].nested {
            total += 1;
        }
        i += 1;
    }
    total
};

const fn before(a: &[u8], b: &[u8]) -> bool {
    let mut i = 0;
    while i < a.len() && i < b.len() {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
        i += 1;
    }
    a.len() < b.len()
}

static NAMES: [Entry; COUNT] = {
    let mut names = [("", 0); COUNT];
    let mut count = 0;
    let mut i = 0;
    while i < SIGNATURES.len() + ROOTS.len() {
        let entry = if i < SIGNATURES.len() {
            let s = SIGNATURES[i];
            i += 1;
            if s.nested {
                continue;
            }
            (s.rendered(), s.compatible_checksum)
        } else {
            let (crc, name) = ROOTS[i - SIGNATURES.len()];
            i += 1;
            (name, crc)
        };
        let mut pos = count;
        while pos > 0 && before(entry.0.as_bytes(), names[pos - 1].0.as_bytes()) {
            names[pos] = names[pos - 1];
            pos -= 1;
        }
        names[pos] = entry;
        count += 1;
    }
    names
};

/// Plausible direct checksums in catalog order, including array roots. This
/// deliberately supplies no substitute for a missing or conflicting checksum.
pub fn candidates(label: &str) -> impl ExactSizeIterator<Item = u32> + use<> {
    let start = NAMES.partition_point(|&(name, _)| name < label);
    let tail = &NAMES[start..];
    let len = tail.partition_point(|&(name, _)| name == label);
    tail[..len].iter().map(|&(_, crc)| crc)
}
