use super::*;
use vrf_testkit::{BitWrite, BitWriter};

type Row = (u32, Vec<u8>, u32);
const IDS: [u32; 10] = [
    2015810256, 2039689165, 1675081106, 1650608271, 640684540, 2293516150, 934544349, 303536822,
    87046630, 1192550726,
];

fn read(rows: &[Row], version: &str, route: Route) -> Result<Grid, Error> {
    let params: Vec<_> = rows
        .iter()
        .map(|(ck, raw, bits)| Parameter {
            compatible_checksum: *ck,
            raw_bits: raw,
            bit_count: *bits,
        })
        .collect();
    decode(&params, &format!("++Ares-Core+release-{version}"), route)
}

fn thorne(rows: &[Row]) -> Result<Grid, Error> {
    read(rows, "13.05", Route::Thorne)
}

fn word(i: usize, v: u32) -> Row {
    (IDS[i], v.to_le_bytes().to_vec(), 32)
}

fn build(nx: u32, ny: u32, edge: bool) -> Vec<Row> {
    let n = nx * ny;
    let mut w = BitWriter::new();
    w.int_packed(n);
    for k in 0..n {
        let x = (k % nx) as i32 - 1;
        let y = (k / nx) as i32 - 1;
        let (status, floor, ceiling, distance) = match (x, y) {
            (0, 0) => (3, -30.0, 30.0, 0.0),
            (1, 0) => (3, -29.5, 30.5, 1.0),
            (2, 0) => (2, -29.5, 30.5, 2.0),
            (-1, -1) if edge => (4, -30.0, 30.0, std::f32::consts::SQRT_2),
            (..=2, ..=1) => (4, 0.0, 0.0, f32::MAX),
            _ => (0, 0.0, 0.0, 0.0),
        };
        let normal = match (x, y) {
            (0, 0) => [32768 + 19660, 32768, 32768 + 26214],
            _ if status == 0 => [32768; 3],
            _ => [32768, 32768, 65535],
        };
        w.int_packed(k + 1)
            .int_packed(9)
            .int_packed(32)
            .f32(floor)
            .int_packed(10)
            .int_packed(32)
            .f32(ceiling)
            .int_packed(11)
            .int_packed(32)
            .f32(distance)
            .int_packed(12)
            .int_packed(48);
        for q in normal {
            w.u16(q);
        }
        w.int_packed(13)
            .int_packed(1)
            .bit(edge && (x, y) == (1, 0))
            .int_packed(14)
            .int_packed(3)
            .bits(status, 3)
            .int_packed(0);
    }
    let (raw, width) = w.int_packed(0).finish();
    vec![
        word(0, u32::MAX),
        word(1, u32::MAX),
        word(2, nx - 2),
        word(3, ny - 2),
        word(4, (-30f32).to_bits()),
        word(5, 30.5f32.to_bits()),
        word(6, 1f32.to_bits()),
        (IDS[7], raw, width),
        (IDS[8], vec![1], 1),
        word(9, nx),
    ]
}

fn grid() -> Vec<Row> {
    build(5, 3, false)
}

fn invalid() -> Vec<Row> {
    vec![
        word(0, 0),
        word(1, 0),
        word(2, 0),
        word(3, 0),
        word(4, f32::MAX.to_bits()),
        word(5, f32::MIN.to_bits()),
        word(6, 0),
        (IDS[8], vec![0], 1),
        word(9, 1),
    ]
}

fn replace(rows: &mut [Row], start: usize, width: usize, v: u32) {
    let raw = &mut rows[7].1;
    for i in 0..width {
        let k = start + i;
        let mask = 1u8 << (k % 8);
        raw[k / 8] = (raw[k / 8] & !mask) | if v >> i & 1 == 1 { mask } else { 0 };
    }
}

#[test]
fn coordinates_use_second_pair_as_maximum_and_x_fastest() {
    for version in ["11.06", "12.03", "13.09", "13.11", "china-13.11"] {
        let g = read(&grid(), version, Route::Thorne).unwrap();
        assert!(g.patch_is_valid);
        assert_eq!((g.min, g.max, g.line_size), ([-1, -1], [3, 1], 5));
        assert_eq!(
            (g.lowest_node, g.highest_node, g.max_distance),
            (-30.0, 30.5, 1.0)
        );
        let q = g.nodes.unwrap();
        assert_eq!(q.len(), 15);
        assert_eq!(q[0].distance, f32::MAX);
        assert_eq!(q[0].status, 4);
        assert_eq!((q[6].xy, q[6].distance, q[6].status), ([0, 0], 0.0, 3));
        assert_eq!(
            q[6].normal,
            FVector {
                x: 19660. / 32767.,
                y: 0.,
                z: 26214. / 32767.
            }
        );
        assert_eq!(
            (q[7].xy, q[7].floor_z, q[7].ceiling_z),
            ([1, 0], -29.5, 30.5)
        );
        assert_eq!((q[8].xy, q[8].status, q[8].distance), ([2, 0], 2, 2.0));
        assert_eq!((q[14].xy, q[14].status, q[14].distance), ([3, 1], 0, 0.0));
    }
}

#[test]
fn capacity_and_index_128_use_a_second_packed_group() {
    for (nx, ny) in [(9, 14), (8, 16), (12, 11), (13, 13)] {
        let rows = build(nx, ny, true);
        for version in ["11.09", "12.00"] {
            let q = read(&rows, version, Route::Pandemic)
                .unwrap()
                .nodes
                .unwrap();
            assert_eq!(q.len(), (nx * ny) as usize);
            assert_eq!(q.last().unwrap().xy, [(nx - 2) as i32, (ny - 2) as i32]);
            assert!(q[nx as usize + 2].edge_point);
            assert_eq!(q[0].distance, std::f32::consts::SQRT_2);
        }
    }
    let mut rows = build(8, 16, true);
    // One-based index 128 overlong-encoded as index zero.
    replace(&mut rows, 16 + 127 * 260, 16, 1);
    assert!(read(&rows, "11.09", Route::Pandemic).is_err());
}

#[test]
fn actor_and_full_build_gate_the_layout() {
    for name in [
        "11.07", "12.10", "12.11", "13.00", "13.06", "13.08", "13.12",
    ] {
        assert_eq!(read(&grid(), name, Route::Thorne), Err(Error::Scope));
    }
    assert_eq!(read(&grid(), "13.05", Route::Pandemic), Err(Error::Scope));
    assert_eq!(decode(&[], "11.09", Route::Thorne), Err(Error::Scope));
    assert!(thorne(&build(12, 11, true)).is_err());
}

#[test]
fn invalid_flag_is_a_separate_layout_with_sentinels() {
    let rows = invalid();
    let g = thorne(&rows).unwrap();
    assert!(!g.patch_is_valid && g.nodes.is_none());
    assert_eq!((g.lowest_node, g.highest_node), (f32::MAX, f32::MIN));
    assert!(read(&rows, "11.09", Route::Thorne).is_ok());
    assert!(read(&rows, "13.01", Route::Thorne).is_ok());
    assert!(read(&rows, "11.09", Route::Pandemic).is_err());
    assert!(read(&rows, "12.00", Route::Thorne).is_err());
    for i in [4, 5, 6, 7] {
        let mut bad = rows.clone();
        bad[i].1[0] ^= 1;
        assert!(thorne(&bad).is_err());
    }
    let mut valid = grid();
    valid[8].1[0] = 0;
    assert!(thorne(&valid).is_err());
    valid.remove(7);
    assert!(thorne(&valid).is_err());
    let mut bad = rows;
    bad[0] = word(0, u32::MAX);
    bad[8] = word(9, 2);
    assert!(thorne(&bad).is_err());
}

#[test]
fn every_parameter_is_ordered_and_bounded() {
    let rows = grid();
    for i in 0..rows.len() {
        let mut t = rows.clone();
        t.remove(i);
        assert!(thorne(&t).is_err());
        let mut t = rows.clone();
        t[i].0 ^= 1;
        assert!(thorne(&t).is_err());
        let mut t = rows.clone();
        t[i].2 -= 1;
        assert!(thorne(&t).is_err());
        let mut t = rows.clone();
        t[i].1.push(0);
        assert!(thorne(&t).is_err());
    }
    for i in [7, 8] {
        let mut t = rows.clone();
        *t[i].1.last_mut().unwrap() |= 128;
        assert!(thorne(&t).is_err());
    }
    let mut t = rows;
    t.swap(0, 2);
    assert!(thorne(&t).is_err());
}

#[test]
fn reject_impossible_coordinates_before_allocating() {
    for (slot, v) in [
        (0, i32::MIN),
        (0, 1),
        (1, 1),
        (2, -1),
        (3, -1),
        (3, i32::MAX),
        (9, 0),
        (9, 3),
    ] {
        let mut t = grid();
        t[slot] = word(slot, v as u32);
        assert_eq!(thorne(&t), Err(Error::Bounds));
    }
    assert_eq!(thorne(&build(17, 10, false)), Err(Error::Bounds));
    let mut bad = grid();
    bad[2] = word(2, 4);
    bad[9] = word(9, 6);
    assert!(thorne(&bad).is_err());
}

#[test]
fn reject_bad_headers_at_unaligned_indices_and_tail() {
    let rows = grid();
    let end = rows[7].2 as usize;
    for bit in [
        0,
        8,
        16,
        24,
        64,
        72,
        112,
        120,
        160,
        168,
        224,
        232,
        241,
        249,
        252,
        8 + 260,
        16 + 260,
        end - 16,
        end - 8,
    ] {
        let mut t = rows.clone();
        t[7].1[bit / 8] ^= 2 << (bit % 8);
        assert!(thorne(&t).is_err(), "header {bit}");
    }
    let mut t = rows.clone();
    t[7].1.push(0);
    t[7].2 += 8;
    assert!(thorne(&t).is_err());
    // Non-minimal two-byte count, shortened tail to preserve total length.
    let mut t = rows;
    t[7].1[0] |= 1;
    t[7].1.insert(1, 0);
    t[7].1.pop();
    assert!(thorne(&t).is_err());
}

#[test]
fn reject_invalid_status_values_normals_or_origin() {
    // Element at bit 8. Payload offsets are relative to its index.
    for (index, offset, width, v) in [
        (0, 249, 3, 5),
        (0, 249, 3, 1),
        (0, 232, 1, 1),
        (0, 120, 32, 1f32.to_bits()),
        (0, 168, 16, 32769),
        (0, 24, 32, 1f32.to_bits()),
        (6, 120, 32, 1f32.to_bits()),
        (6, 168, 16, 0),
        (7, 249, 3, 0),
        (7, 232, 1, 1),
        (7, 120, 32, 0),
        (7, 24, 32, f32::NAN.to_bits()),
        (7, 72, 32, f32::INFINITY.to_bits()),
        (8, 72, 32, f32::INFINITY.to_bits()),
        (8, 72, 32, f32::NAN.to_bits()),
        (8, 168, 16, 1),
        (8, 120, 32, f32::MAX.to_bits()),
        (8, 120, 32, 0),
        (14, 24, 32, (-1f32).to_bits()),
        (14, 72, 32, 1f32.to_bits()),
        (14, 120, 32, 1f32.to_bits()),
        (14, 168, 16, 32769),
    ] {
        let mut t = grid();
        replace(&mut t, 8 + index * 260 + offset, width, v);
        assert!(thorne(&t).is_err(), "node {index} bit {offset} value {v}");
    }
}

#[test]
fn the_origin_cannot_be_a_nonzero_distance_status_two_node() {
    // Preserve the summary of the remaining state-3 node.
    let mut t = grid();
    t[4] = word(4, (-29.5f32).to_bits());
    let start = 8 + 6 * 260;
    replace(&mut t, start + 120, 32, 1f32.to_bits());
    replace(&mut t, start + 168, 16, 32768);
    replace(&mut t, start + 200, 16, 65535);
    replace(&mut t, start + 249, 3, 2);
    assert_eq!(thorne(&t), Err(Error::Node));
}

#[test]
fn summary_comes_from_status_three_even_when_two_exceeds_it() {
    for i in [4, 5, 6] {
        let mut t = grid();
        t[i] = word(i, 2f32.to_bits());
        assert_eq!(thorne(&t), Err(Error::Summary));
    }
}

#[test]
fn late_array_and_node_errors_precede_a_mismatched_summary() {
    let mut rows = grid();
    rows[4] = word(4, 2f32.to_bits());
    assert_eq!(thorne(&rows), Err(Error::Summary));
    let end = rows[7].2 as usize;
    let last = 8 + 14 * 260;
    let mut bad = rows.clone();
    bad[7].1[(end - 8) / 8] ^= 2 << ((end - 8) % 8);
    assert_eq!(thorne(&bad), Err(Error::Array));
    let mut bad = rows.clone();
    bad[7].1[last / 8] ^= 2 << (last % 8);
    assert_eq!(thorne(&bad), Err(Error::Array));
    let mut bad = rows;
    replace(&mut bad, last + 249, 3, 5);
    assert_eq!(thorne(&bad), Err(Error::Node));
}
