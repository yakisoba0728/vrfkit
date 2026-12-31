//! RepLayout fields, RPC argument lists, sparse arrays and ClassNetCache calls.
#![forbid(unsafe_code)]

use crate::{BitBuf, BitWrite, count};

/// Ordered fields, with zero-based handles. Duplicate handles retain their order.
pub type Members = Vec<(u32, BitBuf)>;

/// Append a field list and its zero terminator.
pub fn members(out: &mut BitBuf, fields: &[(u32, BitBuf)]) {
    for (handle, payload) in fields {
        out.field(*handle, payload);
    }
    out.int_packed(0);
}

/// A complete replicated property or RPC argument list with a clear checksum bit.
pub fn layout(fields: &[(u32, BitBuf)]) -> BitBuf {
    let mut out = vec![false];
    members(&mut out, fields);
    out
}

/// Zero-based array edits, including empty, repeated and out-of-order entries.
pub fn array(capacity: u32, items: &[(u32, Members)]) -> BitBuf {
    let mut out = BitBuf::new();
    out.int_packed(capacity);
    for (index, fields) in items {
        assert!(*index < capacity, "array edit outside capacity");
        out.int_packed(index + 1);
        members(&mut out, fields);
    }
    out.int_packed(0);
    out
}

/// Dense array with no skipped entries.
pub fn dense(items: &[Members]) -> BitBuf {
    let mut out = BitBuf::new();
    out.int_packed(count(items.len()));
    for (i, fields) in items.iter().enumerate() {
        out.int_packed(count(i + 1));
        members(&mut out, fields);
    }
    out.int_packed(0);
    out
}

/// A complete RPC sequence or the tail after a RepLayout terminator.
/// The function count includes holes. Empty RPCs still have a length word.
pub fn calls(slots: u32, entries: &[(u32, BitBuf)]) -> BitBuf {
    let mut out = BitBuf::new();
    for (handle, value) in entries {
        assert!(*handle < slots, "RPC handle outside cache");
        out.serialized_int(*handle, slots.max(2)).sized(value);
    }
    out
}

/// Single scalar helpers avoid cloning the reference returned by a writer.
pub fn uint(value: u64, width: u32) -> BitBuf {
    let mut out = BitBuf::new();
    out.uint(value, width);
    out
}

pub fn float(value: f32) -> BitBuf {
    uint(value.to_bits().into(), 32)
}

pub fn guid(id: u32) -> BitBuf {
    let mut out = BitBuf::new();
    out.int_packed(id);
    out
}

/// Append one complete item to a life-change section, including its item
/// index and terminator. The outer array and the parent handle are caller-owned.
pub fn life_change(
    out: &mut BitBuf,
    parent: u32,
    index: u32,
    component: u32,
    life: f32,
    delta: f32,
    alive: bool,
) {
    out.int_packed(index.checked_add(1).unwrap());
    let fields = [
        (parent + 1, guid(component)),
        (parent + 2, float(life)),
        (parent + 3, float(delta)),
        (parent + 4, vec![alive]),
    ];
    members(out, &fields);
}
