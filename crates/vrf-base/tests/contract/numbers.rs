#![forbid(unsafe_code)]

use vrf_base::{BitSpan, Cursor, Fault};

fn reference(r: &mut Cursor<'_>) -> Result<u32, Fault> {
    let position = r.bit_pos();
    let mut total = 0;
    for shift in (0..=28).step_by(7) {
        let byte = r.read_u8()?;
        if shift == 28 && byte & 1 != 0 {
            return Err(Fault::MalformedIntPacked { position });
        }
        if shift == 28 && byte >= 32 {
            return Err(Fault::IntPackedOverflow { position });
        }
        total += u32::from(byte >> 1) << shift;
        if byte & 1 == 0 {
            return Ok(total);
        }
    }
    unreachable!()
}

fn check_packed(bytes: &[u8], shift: usize) {
    let shifted = super::offset(bytes, shift);
    let raw = BitSpan::new(&shifted, shift as u64, bytes.len() as u64 * 8).unwrap();
    for len in 0..=raw.bit_len() {
        let mut slow = raw.slice(0, len).unwrap().cursor();
        let mut fast = slow.clone();
        let mut header = fast.clone();
        let mut minimal = fast.clone();
        let value = reference(&mut slow);
        assert_eq!(fast.packed(), value);
        assert_eq!(fast.bit_pos(), slow.bit_pos());
        let canonical = value.clone().map(|v| {
            let width = (32 - v.leading_zeros()).max(1).div_ceil(7) * 8;
            (u64::from(width) == slow.bit_pos()).then_some(v)
        });
        assert_eq!(minimal.read_minimal_int_packed(), canonical);
        assert_eq!(minimal.position(), slow.position());
        let pair = value.and_then(|n| match n {
            0 => Ok(None),
            _ => reference(&mut slow).map(|bits| Some((n - 1, bits))),
        });
        assert_eq!(header.read_packed_field_header(), pair);
        assert_eq!(header.position(), slow.position());
    }
}

#[test]
fn packed_headers_and_error_precedence_match_a_byte_loop() {
    for shift in 0..8 {
        for last in 0..=255 {
            check_packed(&[255, 255, 255, 255, last, 4, 3, 2], shift);
            check_packed(&[4, 255, last, 254], shift);
            check_packed(&[0, last], shift);
        }
        for input in [
            [3, 5, 7, 9, 0],
            [1, 0, 0, 0, 0],
            [7, 7, 2, 1, 0],
            [2, 1, 1, 1, 1],
            // Exercise the two-group paths with both a complete header
            // and a high group that is present but redundant.
            [255, 254, 255, 254, 1],
            [1, 2, 0, 255, 1],
            [255, 0, 1, 0, 2],
            [1, 0, 255, 255, 3],
            [2, 255, 254, 255, 0],
        ] {
            check_packed(&input, shift);
        }
    }
}

#[test]
fn field_header_group_boundaries_preserve_the_width_and_cursor() {
    for shift in 0..8 {
        for flags in 0u8..16 {
            for mut groups in [[0, 0, 0xfe, 0xaa], [0xfe, 0x80, 0x7e, 0x44], [2, 0, 2, 0]] {
                for (i, byte) in groups.iter_mut().enumerate() {
                    *byte |= (flags >> i) & 1;
                }
                // Exercise both the physical tail and a fourth byte beyond
                // the logical header. check_packed tries every truncation.
                check_packed(&groups[..3], shift);
                check_packed(&groups, shift);
            }
        }
    }
}

#[test]
fn three_group_headers_split_the_middle_and_last_payloads() {
    for middle in 0u8..128 {
        for last in 0u8..128 {
            let value = u32::from(middle) | (u32::from(last) << 7);
            for (a, b, expected) in [
                (2, (middle << 1) | 1, Some((0, value))),
                (
                    3,
                    middle << 1,
                    Some((128 * u32::from(middle), u32::from(last))),
                ),
            ] {
                // The high byte belongs to the next command.
                let data = [a, b, last << 1, 0xff];
                let mut cursor = Cursor::new(&data);
                assert_eq!(cursor.read_packed_field_header(), Ok(expected));
                assert_eq!(cursor.bit_pos(), 24);
                assert_eq!(cursor.read_u8(), Ok(0xff));
            }
        }
    }
}

#[test]
fn serialize_int_matches_the_incremental_ue_rule() {
    for max in (1u32..=259).chain([16384, 0x80000001, u32::MAX]) {
        for raw in (0u32..512).chain([u32::MAX, 0x80000000, u32::MAX - 1]) {
            let mut used = 0;
            let mut expected = 0;
            while used < 32 && (1u32 << used) < max - expected {
                expected |= raw & (1u32 << used);
                used += 1;
            }
            let bytes = raw.to_le_bytes();
            let mut c = Cursor::new(&bytes);
            assert_eq!(c.read_uint(max), Ok(expected));
            assert_eq!(c.bit_pos(), used);
        }
    }
    let mut c = Cursor::with_bit_len(&[0], 1).unwrap();
    assert_eq!(
        c.read_uint(3),
        Err(Fault::Eof {
            position: 1,
            length: 1,
            requested: 1
        })
    );
    assert_eq!(c.bit_pos(), 1);
    assert_eq!(c.read_uint(1), Ok(0));
    assert_eq!(
        c.read_uint(0),
        Err(Fault::InvalidSerializedIntMax { max: 0 })
    );
    assert_eq!(c.bit_pos(), 1);
}

#[test]
fn bounded_integers_check_both_commits_inside_unaligned_windows() {
    for bit in 1u32..=31 {
        let max = (1u32 << bit) + 1;
        for off in 0..8 {
            let data = super::offset(&(1u32 << bit).to_le_bytes(), off);
            let span = BitSpan::new(&data, off as u64, u64::from(bit + 1)).unwrap();
            let mut low = span.slice(0, u64::from(bit - 1)).unwrap().cursor();
            assert_eq!(
                low.read_uint(max),
                Err(Fault::Eof {
                    position: 0,
                    length: u64::from(bit - 1),
                    requested: u64::from(bit)
                })
            );
            assert_eq!(low.bit_pos(), 0);
            let mut high = span.slice(0, u64::from(bit)).unwrap().cursor();
            assert_eq!(
                high.read_uint(max),
                Err(Fault::Eof {
                    position: u64::from(bit),
                    length: u64::from(bit),
                    requested: 1
                })
            );
            assert!(high.at_end());
            let mut full = span.cursor();
            assert_eq!(full.read_uint(max), Ok(1 << bit));
            assert!(full.at_end());
        }
    }
}

fn fields(fields: &[(u64, u32)]) -> Vec<u8> {
    super::pack(
        fields
            .iter()
            .flat_map(|&(v, n)| (0..n).map(move |i| v >> i & 1 != 0)),
    )
}

#[test]
fn every_vector_width_scale_and_truncation_tracks_the_wire() {
    for width in 1u32..=63 {
        let sign = 1u64 << (width - 1);
        let xyz = [sign - 1, sign, 2 * sign - 1];
        for scaled in [true, false] {
            let input = fields(&[
                (u64::from(width) + if scaled { 64 } else { 0 }, 7),
                (xyz[0], width),
                (xyz[1], width),
                (xyz[2], width),
            ]);
            for off in 0..8 {
                let bytes = super::offset(&input, off);
                for bits in 0..=7 + 3 * width {
                    let mut r = BitSpan::new(&bytes, off as u64, u64::from(bits))
                        .unwrap()
                        .cursor();
                    let result = r.read_packed_vector(100);
                    if bits == 7 + 3 * width {
                        let expected = [(sign - 1) as f64, -(sign as f64), -1.0];
                        assert_eq!(
                            result,
                            Ok(expected.map(|v| if scaled { v / 100.0 } else { v }))
                        );
                        assert!(r.at_end());
                    } else {
                        let (position, requested) = match (bits, width) {
                            (0..=6, _) => (0, 7),
                            (_, 1..=21) => (7, 3 * width),
                            _ => (7 + ((bits - 7) / width) * width, width),
                        };
                        assert_eq!(
                            result,
                            Err(Fault::Eof {
                                position: position.into(),
                                length: bits.into(),
                                requested: requested.into()
                            })
                        );
                        assert_eq!(r.bit_pos(), u64::from(position));
                    }
                }
            }
        }
    }
}

#[test]
fn full_precision_vector_and_checked_narrowing() {
    let v: [f64; 3] = [1.000000000002, -9.25, 1.0e100];
    let bytes = fields(&[
        (64, 7),
        (v[0].to_bits(), 64),
        (v[1].to_bits(), 64),
        (v[2].to_bits(), 64),
    ]);
    let mut reader = Cursor::new(&bytes);
    assert_eq!(reader.clone().read_packed_vector(1), Ok(v));
    assert_eq!(
        reader.read_quantized_vector_for_f32(10),
        Err(Fault::InvalidVectorComponent { position: 0 })
    );
    assert_eq!(reader.bit_pos(), 199);
    let bytes = fields(&[(0, 7), (0, 32), (u64::from(1.5f32.to_bits()), 32), (0, 32)]);
    assert_eq!(
        Cursor::new(&bytes).read_quantized_vector(2),
        Ok([0.0, 1.5, 0.0])
    );
}

#[test]
fn rotator_presence_bits_alternate_with_components() {
    for width in 0..=31 {
        let steps = 1u64 << width;
        let raw = fields(&[
            (1, 1),
            (steps / 2, width),
            (0, 1),
            (1, 1),
            (steps - 1, width),
        ]);
        let mut r = Cursor::new(&raw);
        let scale = 360.0 / steps as f32;
        assert_eq!(
            r.read_rotator(width),
            Ok([(steps / 2) as f32 * scale, 0.0, (steps - 1) as f32 * scale])
        );
        assert_eq!(r.bit_pos(), 3 + u64::from(width) * 2);
    }
}
