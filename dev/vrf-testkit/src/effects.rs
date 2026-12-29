//! Editable continuous-effect members and melee RPC samples.
#![forbid(unsafe_code)]

use crate::replication::{float, guid, layout, uint};
use crate::schema::Name;
use crate::{BitBuf, BitWrite};

pub use crate::replication::{Members, dense as array};

fn name(value: Name) -> BitBuf {
    let mut out = BitBuf::new();
    value.write_bits(&mut out);
    out
}

fn source_pair(first: bool, indexed: bool) -> [BitBuf; 2] {
    let source = if indexed {
        Name::Index(0)
    } else {
        Name::text("DedicatedServerWorldSourceID")
    };
    let mut values = [uint(123, 64), name(source)];
    if first {
        values.reverse();
    }
    values
}

/// A tagged list item under the specified parent slot.
pub fn pair(slot: u32, tag: u32, value: &BitBuf) -> Members {
    vec![(slot + 1, guid(tag)), (slot + 2, value.clone())]
}

/// Active effect with three independently editable lists and explicit zeroes.
pub fn active(source_first: bool, indexed: bool) -> Members {
    let [a, b] = source_pair(source_first, indexed);
    let mut vector = BitBuf::new();
    vector.f64(0.125).f64(-0.0).f64(-1.5);
    let mut fields = vec![
        (3, a),
        (4, b),
        (5, vec![false]),
        (6, vec![false]),
        (7, guid(501)),
        (8, uint(0, 8)),
    ];
    for (slot, tag, value) in [
        (9, 3, float(-0.0)),
        (13, 4, vector.clone()),
        (17, 5, guid(456)),
    ] {
        fields.push((slot, array(&[pair(slot, tag, &value)])));
    }
    fields.extend((29..=31).map(|slot| (slot, vector.clone())));
    fields.extend([
        (32, name(Name::text("Head"))),
        (33, float(7.25)),
        (34, uint(3, 3)),
    ]);
    fields
}

/// Stop RPC with a configurable source order, name representation and optional fields.
pub fn effect_stop(first: bool, indexed: bool, code: Option<u64>, clock: Option<f32>) -> BitBuf {
    let [a, b] = source_pair(first, indexed);
    let mut fields = vec![(0, a), (1, b), (2, vec![false]), (3, vec![true])];
    if let Some(value) = code {
        fields.push((5, uint(value, 2)));
    }
    if let Some(value) = clock {
        fields.push((6, float(value)));
    }
    layout(&fields)
}

/// A melee trace with presence bits selected by the caller.
pub fn melee_hit(flags: u8, bone: Option<&str>) -> BitBuf {
    let mut hit = BitBuf::new();
    let (x, time) = if flags & 2 != 0 {
        (300, 0.)
    } else {
        (360, 0.5)
    };
    let point = |out: &mut BitBuf, x| {
        out.vector_with_width([x, -7, 9], 10, true);
    };
    hit.u8(flags).f32(time);
    point(&mut hit, x);
    hit.u16(1).u16(32768).u16(32768);
    if flags & 4 == 0 {
        point(&mut hit, x + 30);
    }
    if flags & 8 == 0 {
        hit.u16(32768).u16(65535).u16(32768);
    }
    for end in [300, 420] {
        point(&mut hit, end);
    }
    if flags & 64 == 0 {
        hit.f32(2.25);
    }
    if flags & 16 == 0 {
        hit.i32(3);
    }
    hit.int_packed(301)
        .int_packed(500)
        .int_packed(0)
        .i32(-1)
        .int_packed(502);
    bone.map_or(Name::Index(0), Name::text).write_bits(&mut hit);
    hit.u8(2);
    hit
}

pub fn melee_rpc(hit: &[bool], backstab: Option<bool>) -> BitBuf {
    let mut out = vec![false];
    out.field(0, hit);
    if let Some(flag) = backstab {
        out.field(1, &[flag]);
    }
    out.int_packed(0);
    out
}
