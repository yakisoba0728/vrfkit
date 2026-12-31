//! ActiveGameplayEffects fast-array and ClassNetCache samples.
#![forbid(unsafe_code)]

use crate::replication::{Members, calls, dense, float, guid, members, uint};
use crate::schema::Name;
use crate::{BitBuf, BitWrite};

/// One removed and one changed item after the delta keys.
pub fn header() -> BitBuf {
    let mut out = vec![true];
    for word in [9, 7, 1, 1, 55, 91] {
        out.i32(word);
    }
    out
}

pub fn attributes(name: &str, id: u32) -> BitBuf {
    let mut example = BitBuf::new();
    example.fstring("Example");
    let mut target = BitBuf::new();
    target.i32(1);
    Name::text(name).write_bits(&mut target);
    target.int_packed(id);
    dense(&[vec![
        (28, example),
        (29, target),
        (30, guid(191)),
        (31, float(-0.25)),
    ]])
}

pub fn context(mask: u8, extra: u8) -> BitBuf {
    let mut out = uint(3, 9);
    out.bits(mask.into(), 7);
    for (flag, id) in [(1, 1234), (2, 5678)] {
        if mask & flag != 0 {
            out.int_packed(id);
        }
    }
    out.bits(extra.into(), 2);
    if extra & 1 != 0 {
        out.u32(11);
    }
    if extra & 2 != 0 {
        out.int_packed(20_000);
    }
    out
}

pub fn modifiers() -> BitBuf {
    dense(&[0.25, -0.5].map(|n| vec![(39, float(n))]))
}

/// The sparse handles leave room for negative tests to insert unknown fields.
pub fn fields() -> Members {
    vec![
        (26, guid(301)),
        (27, attributes("Example", 191)),
        (33, float(4.25)),
        (34, float(0.125)),
        (35, float(1.)),
        (36, vec![true]),
        (37, vec![true]),
        (38, modifiers()),
        (41, uint(3, 32)),
        (42, uint(0, 16)),
        (45, context(3, 3)),
        (46, float(1.5)),
        (47, uint(0, 2)),
        (48, uint(0, 16)),
        (51, float(67.)),
    ]
}

pub fn body(items: &[(u32, BitBuf)]) -> BitBuf {
    let mut out = header();
    members(&mut out, items);
    out
}

pub fn tail(handle: u32, payload: &BitBuf) -> BitBuf {
    calls(37, &[(handle, payload.clone())])
}
