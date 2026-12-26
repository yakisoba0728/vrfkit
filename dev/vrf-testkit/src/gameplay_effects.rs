//! Independent synthetic ActiveGameplayEffects bodies and ClassNetCache framing.

use crate::{BitWrite, BitWriter};

fn member(b: &mut BitWriter, handle: u32, payload: &[bool]) {
    b.int_packed(handle + 1)
        .int_packed(payload.len() as u32)
        .extend_bits(payload);
}

pub fn header() -> BitWriter {
    let mut b = BitWriter::new();
    b.bit(true).i32(9).i32(7).i32(1).i32(1).i32(55).i32(91);
    b
}

pub fn attributes(name: &str, guid: u32) -> BitWriter {
    let mut b = BitWriter::new();
    b.int_packed(1).int_packed(1);
    member(&mut b, 28, BitWriter::new().fstring("Example"));
    member(
        &mut b,
        29,
        BitWriter::new()
            .i32(1)
            .bit(false)
            .fstring(name)
            .i32(0)
            .int_packed(guid),
    );
    member(&mut b, 30, BitWriter::new().int_packed(191));
    member(&mut b, 31, BitWriter::new().f32(-0.25));
    b.int_packed(0).int_packed(0);
    b
}

pub fn context(mask: u8, extra: u8) -> BitWriter {
    let mut b = BitWriter::new();
    b.bits(3, 9).bits(mask.into(), 7);
    if mask & 1 != 0 {
        b.int_packed(1234);
    }
    if mask & 2 != 0 {
        b.int_packed(5678);
    }
    b.bits(extra.into(), 2);
    if extra & 1 != 0 {
        b.u32(11);
    }
    if extra & 2 != 0 {
        b.int_packed(20_000);
    }
    b
}

pub fn modifiers() -> BitWriter {
    let mut b = BitWriter::new();
    b.int_packed(2);
    for (i, value) in [(1, 0.25), (2, -0.5)] {
        b.int_packed(i);
        member(&mut b, 39, BitWriter::new().f32(value));
        b.int_packed(0);
    }
    b.int_packed(0);
    b
}

pub fn fields() -> Vec<(u32, BitWriter)> {
    let mut b = Vec::new();
    let mut add = |h, v: &BitWriter| b.push((h, v.clone()));
    add(26, BitWriter::new().int_packed(301));
    add(27, &attributes("Example", 191));
    add(33, BitWriter::new().f32(4.25));
    add(34, BitWriter::new().f32(0.125));
    add(35, BitWriter::new().f32(1.0));
    add(36, &vec![true]);
    add(37, &vec![true]);
    add(38, &modifiers());
    add(41, BitWriter::new().i32(3));
    add(42, &vec![false; 16]);
    add(45, &context(3, 3));
    add(46, BitWriter::new().f32(1.5));
    add(47, &vec![false; 2]);
    add(48, &vec![false; 16]);
    add(51, BitWriter::new().f32(67.0));
    b
}

pub fn body(items: &[(u32, BitWriter)]) -> BitWriter {
    let mut b = header();
    for (h, bits) in items {
        member(&mut b, *h, bits);
    }
    b.int_packed(0);
    b
}

pub fn tail(h: u32, b: &BitWriter) -> BitWriter {
    let mut t = BitWriter::new();
    t.serialized_int(h, 37)
        .int_packed(b.bit_len())
        .extend_bits(b);
    t
}
