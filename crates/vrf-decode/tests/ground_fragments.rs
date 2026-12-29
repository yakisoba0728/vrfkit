#![cfg(feature = "array")]

use vrf_decode::replicated::{
    Error,
    fragments::{Entry, Member, decode},
};
use vrf_testkit::{BitWrite, BitWriter};

fn resolve(h: u32) -> Option<Member> {
    Some(match h {
        0 => Member::Id,
        1 => Member::Active,
        2 => Member::Status,
        3 => Member::Segments,
        4 => Member::Begin,
        5 => Member::End,
        6 => Member::Points,
        7 => Member::Point,
        8 => Member::Ceilings,
        9 => Member::PointCeiling,
        10 => Member::Distances,
        11 => Member::PointDistance,
        12 => Member::Junctions,
        13 => Member::X,
        14 => Member::Y,
        15 => Member::TravelDistance,
        16 => Member::Ceiling,
        17 => Member::Floor,
        _ => return None,
    })
}

fn packed(w: &mut BitWriter, handle: u32, value: &[bool]) {
    w.int_packed(handle + 1)
        .int_packed(value.len() as u32)
        .extend_bits(value);
}

fn nested(h: u32, item: &[bool]) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(1).int_packed(1);
    packed(&mut w, h, item);
    w.int_packed(0).int_packed(0);
    w
}

fn entry(members: &[bool]) -> BitWriter {
    let mut body = BitWriter::new();
    body.bit(true)
        .bits(9, 32)
        .bits(7, 32)
        .bits(1, 32)
        .bits(1, 32)
        .bits(6, 32)
        .bits(8, 32)
        .extend_bits(members)
        .int_packed(0);
    let mut result = BitWriter::new();
    result
        .bit(false)
        .int_packed(body.len() as u32)
        .extend_bits(&body);
    result
}

fn read(w: &BitWriter) -> Result<Vec<Entry>, Error> {
    let (bytes, bits) = w.finish();
    decode(&bytes, bits, resolve)
}

fn member(h: u32, raw: &[bool]) -> BitWriter {
    let mut members = BitWriter::new();
    packed(&mut members, h, raw);
    entry(&members)
}

#[test]
fn full_cell_and_status_only_change_are_independent_entries() {
    let mut fields = BitWriter::new();
    packed(&mut fields, 0, BitWriter::new().bits(12, 32));
    packed(&mut fields, 1, &[false]);
    packed(&mut fields, 2, &[false, true, false]);
    let mut segments = BitWriter::new();
    segments.int_packed(1).int_packed(1);
    packed(&mut segments, 4, &[false; 8]);
    packed(&mut segments, 5, &[false; 8]);
    segments.int_packed(0).int_packed(0);
    packed(&mut fields, 3, &segments);
    packed(&mut fields, 6, &nested(7, &[false; 192]));
    let f = 1.5f32.to_bits() as u64;
    for h in [8, 10] {
        packed(&mut fields, h, &nested(h + 1, BitWriter::new().bits(f, 32)));
    }
    packed(&mut fields, 12, &[false; 16]);
    for h in [13, 14] {
        packed(&mut fields, h, &[true; 32]);
    }
    for h in 15..=17 {
        packed(&mut fields, h, BitWriter::new().bits(f, 32));
    }
    let mut w = entry(&fields);
    let next = w.len() as u32;
    w.extend_bits(&member(2, &[true, false, false]));
    let entries = read(&w).unwrap();
    assert_eq!(entries.len(), 2);
    let e = &entries[0];
    assert_eq!(e.bit_offset + e.bit_count, next);
    assert_eq!(entries[1].bit_offset, next + 17);
    assert_eq!(e.deleted, [6]);
    assert_eq!(
        (
            e.header.array_replication_key,
            e.header.base_replication_key
        ),
        (9, 7)
    );
    let cell = &e.changes[0];
    assert_eq!(
        (cell.replication_id, cell.id, cell.active),
        (8, Some(12), Some(false))
    );
    assert_eq!(
        (cell.status, cell.grid_x, cell.grid_y),
        (Some(2), Some(-1), Some(-1))
    );
    assert_eq!(cell.points.as_ref().unwrap().len(), 1);
    assert_eq!(cell.segments.as_deref().unwrap(), [[0, 0]]);
    assert_eq!(cell.ceilings.as_deref().unwrap(), [1.5]);
    assert_eq!(cell.distances.as_deref().unwrap(), [1.5]);
    assert!(cell.junctions_cleared);
    assert_eq!(
        [cell.floor, cell.ceiling, cell.travel_distance],
        [Some(1.5); 3]
    );
    let delta = &entries[1].changes[0];
    assert_eq!(delta.status, Some(1));
    assert_eq!(delta.points, None);
    assert!(!delta.junctions_cleared);
    w.pop();
    assert!(read(&w).is_err());
}

#[test]
fn truncation_padding_header_and_reused_replication_ids_are_refusals() {
    let w = member(2, &[true, false, false]);
    for n in 0..w.len() {
        assert!(read(&w[..n].to_vec()).is_err());
    }
    for position in [0, 17, 17 + 65 + 31, 17 + 97 + 31] {
        let mut corrupt = w.clone();
        corrupt[position] = !corrupt[position];
        assert!(read(&corrupt).is_err());
    }
    let mut duplicate = w.clone();
    duplicate[17 + 161..17 + 193].copy_from_slice(&w[17 + 129..17 + 161]);
    assert!(read(&duplicate).is_err());
    assert!(read(w.clone().bit(false)).is_err());
    let (mut bytes, bits) = w.finish();
    *bytes.last_mut().unwrap() |= 0x80;
    assert!(decode(&bytes, bits, resolve).is_err());
}

#[test]
fn reject_unknown_duplicate_misplaced_and_wrong_width_members() {
    for w in [
        entry(&[]),
        member(99, &[true]),
        member(1, &[false, false]),
        member(2, &[false, false, true]),
        member(4, &[false; 8]),
        member(17, &[true; 32]),
        member(6, &nested(7, &[true; 192])),
        member(8, &nested(11, &[false; 32])),
        member(3, &nested(4, &[false; 8])),
    ] {
        assert!(read(&w).is_err());
    }
    for handles in [[1, 1], [1, 0]] {
        let mut w = BitWriter::new();
        for h in handles {
            packed(&mut w, h, &vec![false; if h == 1 { 1 } else { 32 }]);
        }
        assert!(read(&entry(&w)).is_err());
    }
    let w = member(2, &[false; 3]);
    let (bytes, bits) = w.finish();
    assert_eq!(decode(&bytes, bits, |_| None), Err(Error::Scope));
}

#[test]
fn require_dense_arrays_and_only_explicit_zero_junctions() {
    for h in [3, 6, 8, 10, 12] {
        assert!(read(&member(h, &[false; 16])).is_ok());
        for n in [1, 4097, u32::MAX] {
            assert!(read(&member(h, BitWriter::new().int_packed(n).int_packed(0))).is_err());
        }
        let mut noncanonical = BitWriter::new();
        noncanonical.bits(1, 8).int_packed(0).int_packed(0);
        assert!(read(&member(h, &noncanonical)).is_err());
    }
    for h in [6, 8, 10] {
        let mut a = nested(h + 1, &vec![false; if h == 6 { 192 } else { 32 }]);
        assert!(read(&member(h, &a)).is_ok());
        a[9] = false;
        assert!(read(&member(h, &a)).is_err());
    }
}
