#![cfg(feature = "array")]

use vrf_bitio::BitReader;
use vrf_decode::replicated::{
    Error,
    delta::{self, Delta, Field, Layout, Resize, Value},
    value::{self, Kind},
};
use vrf_testkit::{BitWrite, BitWriter};

const ROOT: Field = Field {
    handle: 12,
    compatible_checksum: 101,
};

fn resolve(parent: Field, handle: u32) -> Option<(u32, Layout)> {
    Some(match (parent.handle, parent.compatible_checksum, handle) {
        (12, 101, 13) => (202, Layout::Scalar(Kind::Flag)),
        (12, 101, 14) => (303, Layout::Array(Resize::RequireEdits)),
        (14, 303, 15) => (404, Layout::Scalar(Kind::NetGuid)),
        (14, 303, 16) => (505, Layout::Opaque),
        (12, 101, 17) => (606, Layout::Empty),
        (12, 101, 18) => (707, Layout::FalliblePoint),
        _ => return None,
    })
}

fn read(w: &BitWriter) -> Result<Delta, Error> {
    let (bytes, bits) = w.finish();
    delta::decode(&bytes, bits, ROOT, Resize::RequireEdits, resolve)
}

fn member(w: &mut BitWriter, h: u32, body: &[bool]) {
    w.int_packed(h + 1)
        .int_packed(body.len() as u32)
        .extend_bits(body);
}

fn one(h: u32, body: &[bool]) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(3).int_packed(2);
    member(&mut w, h, body);
    w.int_packed(0).int_packed(0);
    w
}

#[test]
fn nested_deltas_preserve_the_exact_unaligned_child_and_absolute_offset() {
    let mut inner = BitWriter::new();
    inner.int_packed(150).int_packed(143);
    member(&mut inner, 15, BitWriter::new().int_packed(0));
    member(&mut inner, 16, &[true, false, true]);
    inner.int_packed(0).int_packed(0);
    let mut w = BitWriter::new();
    w.int_packed(8).int_packed(7);
    member(&mut w, 13, &[false]);
    member(&mut w, 14, &inner);
    member(&mut w, 17, &[]);
    w.int_packed(0).int_packed(0);
    let tree = read(&w).unwrap();
    assert_eq!(tree.leaf_counts(), (3, 1));
    assert_eq!((tree.capacity, tree.edits[0].index), (8, 6));
    let m = &tree.edits[0].members;
    assert_eq!(m[0].value, Value::Scalar(value::Value::Flag(false)));
    assert_eq!(m[2].value, Value::Empty);
    let Value::Array(sub) = &m[1].value else {
        panic!()
    };
    assert_eq!((sub.capacity, sub.edits[0].index), (150, 142));
    let fields = &sub.edits[0].members;
    assert_eq!(fields[0].value, Value::Scalar(value::Value::NetGuid(0)));
    assert_eq!(fields[1].value, Value::Opaque);
    let pos = fields[1].bit_offset as usize;
    assert_eq!(pos % 8, 1);
    assert_eq!(&w[pos..pos + 3], &[true, false, true]);
    assert_eq!(fields[1].bit_count, 3);
    for i in 0..w.len() {
        assert!(read(&w[..i].to_vec()).is_err(), "truncated at {i}");
    }
    assert!(read(w.clone().bit(false)).is_err());
    let (mut bytes, bits) = w.finish();
    *bytes.last_mut().unwrap() |= 0x80;
    assert!(delta::decode(&bytes, bits, ROOT, Resize::RequireEdits, resolve).is_err());
    let (unaligned, n) = BitWriter::new().bit(true).extend_bits(&w).finish();
    let mut r = BitReader::with_bit_len(&unaligned, n.into()).unwrap();
    assert!(r.read_bit().unwrap());
    assert_eq!(
        delta::read(r, ROOT, Resize::RequireEdits, resolve).unwrap(),
        tree
    );
}

#[test]
fn only_measured_positive_resizes_carry_a_second_zero() {
    let read =
        |bytes: &[u8], policy| delta::decode(bytes, bytes.len() as u32 * 8, ROOT, policy, resolve);
    for policy in [Resize::RequireEdits, Resize::AllowDoubleZero] {
        assert_eq!(read(&[0, 0], policy).unwrap().capacity, 0);
        for b in [
            &[0, 0, 0][..],
            &[2, 0],
            &[2, 0, 2],
            &[2, 0, 0, 0],
            &[2, 2, 0, 0],
        ] {
            assert!(read(b, policy).is_err());
        }
    }
    assert!(read(&[2, 0, 0], Resize::RequireEdits).is_err());
    assert!(
        read(&[2, 0, 0], Resize::AllowDoubleZero)
            .unwrap()
            .resize_only()
    );
    let (mut raw, n) = one(17, &[]).finish();
    raw.push(0);
    assert!(delta::decode(&raw, n + 8, ROOT, Resize::AllowDoubleZero, resolve).is_err());
}

#[test]
fn unknown_members_bad_widths_and_malformed_nested_values_refuse_the_root() {
    for w in [
        one(13, &[]),
        one(13, &[true, false]),
        one(15, &[false]),
        one(17, &[false]),
        one(14, &one(13, &[false])),
        one(14, &one(16, &[])),
        one(14, &one(15, BitWriter::new().u8(1).u8(0))),
        one(14, one(15, BitWriter::new().u8(0)).bit(false)),
    ] {
        assert!(read(&w).is_err());
    }
    let (raw, n) = one(13, &[true]).finish();
    assert_eq!(
        delta::decode(&raw, n, ROOT, Resize::RequireEdits, |_, _| Some((
            0,
            Layout::Opaque
        ))),
        Err(Error::Scope)
    );
}

#[test]
fn nonfinite_points_remain_opaque_only_on_the_explicit_layout() {
    let point = |lanes: [f64; 3]| {
        let mut bits = BitWriter::new();
        for value in lanes {
            bits.bits(value.to_bits(), 64);
        }
        bits
    };
    for lane in 0..3 {
        // Include a NaN with only the low fraction bit set. Do not
        // normalize the words before testing the exponent and fraction.
        for value in [
            f64::NAN,
            f64::from_bits(0x7ff0_0000_0000_0001),
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let mut lanes = [-0.0, f64::MAX, f64::MIN];
            lanes[lane] = value;
            let mut xyz = point(lanes);
            let w = one(18, &xyz);
            let result = read(&w).unwrap();
            assert_eq!(result.leaf_counts(), (0, 1));
            let member = &result.edits[0].members[0];
            assert_eq!((member.bit_count, &member.value), (192, &Value::Opaque));
            let (raw, n) = w.finish();
            assert!(
                delta::decode(&raw, n, ROOT, Resize::RequireEdits, |_, _| Some((
                    707,
                    Layout::Scalar(Kind::Vector)
                )))
                .is_err()
            );
            let wrong = Field {
                compatible_checksum: 102,
                ..ROOT
            };
            assert!(delta::decode(&raw, n, wrong, Resize::RequireEdits, resolve).is_err());
            assert!(read(&one(18, &xyz[..191])).is_err());
            xyz.bit(false);
            assert!(read(&one(18, &xyz)).is_err());
        }
    }
    for lanes in [
        [0.0, -0.0, f64::MIN_POSITIVE],
        [f64::MIN, f64::MAX, f64::from_bits(1)],
    ] {
        let result = read(&one(18, &point(lanes))).unwrap();
        assert_eq!(result.leaf_counts(), (1, 0));
        let Value::Scalar(value::Value::Vector(v)) = &result.edits[0].members[0].value else {
            panic!("finite point");
        };
        assert_eq!(v.to_array().map(f64::to_bits), lanes.map(f64::to_bits));
    }
}

#[test]
fn minimal_ordered_keys_are_required_at_every_level() {
    for indices in [[2, 1], [3, 3], [1, 4]] {
        let mut w = BitWriter::new();
        w.int_packed(3);
        for i in indices {
            w.int_packed(i);
            member(&mut w, 13, &[true]);
            w.int_packed(0);
        }
        assert!(read(w.int_packed(0)).is_err());
    }
    for duplicate in [13, 17] {
        let mut w = BitWriter::new();
        w.int_packed(1).int_packed(1);
        member(
            &mut w,
            duplicate,
            if duplicate == 13 { &[false] } else { &[] },
        );
        member(&mut w, 13, &[true]);
        assert!(read(w.int_packed(0).int_packed(0)).is_err());
    }
    let valid = one(13, &[true]);
    for start in [0, 8, 16, 24, 33, 41] {
        let mut bad = valid.clone();
        bad[start] = true;
        bad.splice(start + 8..start + 8, [false; 8]);
        assert!(read(&bad).is_err());
    }
}

#[test]
fn hostile_capacities_depth_and_member_counts_are_bounded() {
    let mut w = BitWriter::new();
    w.int_packed(vrf_decode::MAX_ELEMENTS + 1)
        .int_packed(0)
        .int_packed(0);
    let (raw, n) = w.finish();
    assert!(delta::decode(&raw, n, ROOT, Resize::AllowDoubleZero, resolve).is_err());
    let mut deep = BitWriter::new();
    deep.int_packed(0).int_packed(0);
    for _ in 0..vrf_decode::MAX_RECURSION_DEPTH {
        deep = one(0, &deep);
    }
    let (raw, n) = deep.finish();
    assert_eq!(
        delta::decode(&raw, n, ROOT, Resize::RequireEdits, |_, _| Some((
            1,
            Layout::Array(Resize::RequireEdits)
        ))),
        Err(Error::Layout)
    );
    let mut wide = BitWriter::new();
    wide.int_packed(1).int_packed(1);
    for h in 0..=vrf_decode::MAX_FIELDS_PER_ELEMENT {
        member(&mut wide, h, &[]);
    }
    let (raw, n) = wide.int_packed(0).int_packed(0).finish();
    assert_eq!(
        delta::decode(&raw, n, ROOT, Resize::RequireEdits, |_, _| Some((
            1,
            Layout::Empty
        ))),
        Err(Error::Layout)
    );
}
