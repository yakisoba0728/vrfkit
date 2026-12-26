//! Synthetic replicated arrays and effect observations shared by decoder
//! and reader tests. Members stay editable to exercise malformed windows.

use super::{BitWrite, BitWriter};

/// Ordered zero-based field handles with their exact payloads.
pub type Members = Vec<(u32, BitWriter)>;

/// A dense array with explicit item and array terminators.
pub fn array(items: &[Members]) -> BitWriter {
    let mut bits = BitWriter::new();
    bits.int_packed(items.len() as u32);
    for (i, members) in items.iter().enumerate() {
        bits.int_packed(i as u32 + 1);
        for (slot, value) in members {
            bits.int_packed(slot + 1)
                .int_packed(value.bit_len())
                .extend_bits(value);
        }
        bits.int_packed(0);
    }
    bits.int_packed(0);
    bits
}

/// One packed tag and value under a given list field.
pub fn pair(slot: u32, tag: u32, value: &BitWriter) -> Members {
    vec![
        (slot + 1, BitWriter::new().int_packed(tag).clone()),
        (slot + 2, value.clone()),
    ]
}

/// A full item including all three tagged lists and explicit false and zero
/// values. The 64-bit components include a signed zero.
pub fn active(source_first: bool, indexed: bool) -> Members {
    let source = if indexed {
        BitWriter::new().bit(true).int_packed(0).clone()
    } else {
        BitWriter::new()
            .bit(false)
            .fstring("DedicatedServerWorldSourceID")
            .i32(0)
            .clone()
    };
    let mut vector = BitWriter::new();
    for n in [0.125_f64, -0.0, -1.5] {
        vector.bytes(&n.to_le_bytes());
    }
    let mut members = vec![
        (3, BitWriter::new().bits(123, 64).clone()),
        (4, source),
        (5, vec![false]),
        (6, vec![false]),
        (7, BitWriter::new().int_packed(501).clone()),
        (8, vec![false; 8]),
        (9, array(&[pair(9, 3, BitWriter::new().f32(-0.0))])),
        (13, array(&[pair(13, 4, &vector)])),
        (17, array(&[pair(17, 5, BitWriter::new().int_packed(456))])),
        (29, vector.clone()),
        (30, vector.clone()),
        (31, vector),
        (
            32,
            BitWriter::new().bit(false).fstring("Head").i32(0).clone(),
        ),
        (33, BitWriter::new().f32(7.25).clone()),
        (34, BitWriter::new().bits(3, 3).clone()),
    ];
    if source_first {
        let (left, right) = members.split_at_mut(1);
        std::mem::swap(&mut left[0].1, &mut right[0].1);
    }
    members
}
