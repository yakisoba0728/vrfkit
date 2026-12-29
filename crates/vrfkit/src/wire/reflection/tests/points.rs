use super::*;

const PATCH: u32 = 3_532_098_156;

fn patch(points: &[[f64; 3]], width: u32) -> (NetGuidCache, FieldRecord) {
    let b = binding("12.01", Scope::Main, PATCH);
    let mut body = BitWriter::new();
    body.int_packed(2 * points.len() as u32);
    for (i, point) in points.iter().enumerate() {
        let mut value = BitWriter::new();
        for v in point {
            value.bits(v.to_bits(), 64);
        }
        value.bit(false);
        body.int_packed(2 * i as u32 + 2)
            .int_packed(34)
            .int_packed(width)
            .extend_bits(&value[..width as usize])
            .int_packed(0);
    }
    let (raw, bits) = body.int_packed(0).finish();
    let (c, mut row) = source(b, &raw, &[(1, b.name, 813_012_124)]);
    row.bit_count = bits;
    (c, row)
}

#[test]
fn each_nonfinite_lane_preserves_sparse_indices_and_both_finite_neighbors() {
    let d = decoder("12.01");
    let left = [f64::MAX, f64::MIN, -0.0];
    let right = [f64::MIN_POSITIVE, f64::from_bits(1), 0.0];
    for axis in 0..3 {
        for (v, kind) in [
            (f64::NAN, 0),
            (f64::from_bits(0xfff0_0000_0000_0001), 0),
            (f64::INFINITY, 1),
            (f64::NEG_INFINITY, 2),
        ] {
            let mut gap = [1.; 3];
            gap[axis] = v;
            let (c, row) = patch(&[left, gap, right], 192);
            let s = PacketSchema(&c);
            let counts = d.patch_point_counts(s, &row, Scope::Main).unwrap().unwrap();
            let mut expected = [NonFinite::default(); 3];
            expected[axis] = NonFinite {
                nan: u64::from(kind == 0),
                positive_infinity: u64::from(kind == 1),
                negative_infinity: u64::from(kind == 2),
            };
            assert_eq!((counts.finite, counts.gaps, counts.lanes), (2, 1, expected));
            let a = d.array(s, &row, Scope::Main).unwrap().unwrap();
            let points: Vec<_> = a.points().unwrap().collect();
            assert!(points.iter().map(|p| p.index).eq([1, 3, 5]));
            assert_eq!(points[1].coordinates, None);
            assert_eq!(a.delta.edits[1].members[0].bit_count, 192);
            for (point, vector) in [(points[0], left), (points[2], right)] {
                assert_eq!(
                    point.coordinates.unwrap().to_array().map(f64::to_bits),
                    vector.map(f64::to_bits)
                );
            }
        }
    }
}

#[test]
fn gap_count_is_per_member_and_cannot_mask_bad_structure_or_scope() {
    let d = decoder("12.01");
    let gap = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    for width in [191, 193] {
        let (c, row) = patch(&[gap], width);
        assert!(
            d.patch_point_counts(PacketSchema(&c), &row, Scope::Main)
                .unwrap()
                .is_err()
        );
    }
    let (mut c, mut row) = patch(&[gap, gap], 192);
    let read = |c: &NetGuidCache, row: &FieldRecord| {
        d.patch_point_counts(PacketSchema(c), row, Scope::Main)
    };
    let counts = read(&c, &row).unwrap().unwrap();
    assert_eq!((counts.finite, counts.gaps), (0, 2));
    assert_eq!(
        (
            counts.lanes[0].nan,
            counts.lanes[1].positive_infinity,
            counts.lanes[2].negative_infinity
        ),
        (2, 2, 2)
    );
    assert!(
        d.patch_point_counts(PacketSchema(&c), &row, Scope::Checkpoint)
            .unwrap()
            .is_err()
    );
    row.bit_count -= 1;
    assert!(read(&c, &row).unwrap().is_err());
    row.bit_count += 1;
    set_field(&mut c, 1, 33, "Patch Locations_0", 813_012_123);
    assert_eq!(read(&c, &row), Some(Err(Error::Declaration)));
    row.compatible_checksum = Some(PATCH + 1);
    assert!(read(&c, &row).is_none());
}
