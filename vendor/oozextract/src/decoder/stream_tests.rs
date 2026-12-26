use super::*;
use pointer::{input, output};

// Table headers are MSB first, entropy payloads need their own lane order.
fn table(parts: &[(u32, usize)]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut bits = 0;
    for &(value, width) in parts {
        for i in (0..width).rev() {
            if bits % 8 == 0 {
                data.push(0);
            }
            data[bits / 8] |= ((value >> i) as u8 & 1) << (7 - bits % 8);
            bits += 1;
        }
    }
    data
}

fn tans_header(bits: u32, first: u32, weight: u32, last: u32) -> Vec<u8> {
    table(&[
        (bits - 8, 3),
        (0, 1),
        (0, 3),
        (bits, 4),
        (first, 8),
        (weight, bits as usize),
        (last, 8),
    ])
}

fn tans(bytes: &[u8], extra: usize, size: usize) -> Res<Vec<u8>> {
    let mut backing = bytes.to_vec();
    backing.resize(bytes.len() + extra, 127);
    let mut dst = vec![255; size];
    let mut core = Core::new(&backing, &mut dst, &mut [], &mut [], 0, size);
    let used = core.decode_tans(input(0), bytes.len(), output(0), size)?;
    assert_eq!(used, bytes.len());
    Ok(dst)
}

#[test]
fn a_tans_block_needs_no_padding_in_the_next_stream() {
    let mut bytes = tans_header(8, 65, 1, 66);
    // The five starting states consume all five data bytes. With
    // weights 1 and 255 these states advance without consuming any bits.
    bytes.extend([8; 5]);
    let mut expected = vec![66; 10];
    expected.extend([6; 5]);
    for extra in [8, 0, 1, 2, 3] {
        assert_eq!(
            tans(&bytes, extra, 15).ok().as_ref(),
            Some(&expected),
            "extra {extra}"
        );
    }
}

#[test]
fn a_tans_symbol_must_not_appear_twice() {
    let mut bytes = tans_header(8, 65, 1, 65);
    bytes.extend([8; 5]);
    assert!(tans(&bytes, 8, 15).is_err());
}

#[test]
fn sparse_tans_weights_are_nonzero_and_ordered() {
    for weight in [0, 129, 255] {
        let mut bytes = tans_header(8, 65, weight, 66);
        bytes.extend([8; 5]);
        assert!(tans(&bytes, 8, 15).is_err());
    }
}

#[test]
fn tans_table_bit_widths_stay_within_the_declared_precision() {
    for width in [0, 9, 15] {
        let mut bytes = table(&[(0, 7), (width, 4)]);
        bytes.resize(12, 0);
        assert!(tans(&bytes, 8, 15).is_err());
    }
}

#[test]
fn dense_tans_tables_need_multiple_symbols() {
    let mut bytes = table(&[(0, 3), (1, 1), (0, 3), (0, 8)]);
    bytes.resize(12, 0);
    assert!(tans(&bytes, 8, 15).is_err());
}

#[test]
fn both_ends_of_the_tans_payload_must_meet() {
    for count in [4, 6, 7] {
        let mut bytes = tans_header(8, 65, 1, 66);
        bytes.extend(vec![8; count]);
        assert!(tans(&bytes, 8, 15).is_err());
    }
}

#[test]
fn the_five_final_states_must_fit_in_bytes() {
    let mut bytes = tans_header(9, 65, 1, 66);
    bytes.extend([255; 7]);
    assert!(tans(&bytes, 8, 5).is_err());
}

#[test]
fn dense_tans_table_resumes_in_the_middle_of_a_byte() {
    // Two consecutive symbols. Rice quotient lengths 1 and 7, then
    // suffixes 0 and 127, describe the same weights 1 and 255.
    let mut bytes = table(&[
        (0, 3),
        (1, 1),
        (0, 3),
        (1, 8),
        (0, 2),
        (1, 2),
        (1, 8),
        (0, 1),
        (127, 7),
    ]);
    bytes.extend([8; 5]);
    let mut expected = vec![1; 10];
    expected.extend([6; 5]);
    assert_eq!(tans(&bytes, 0, 15).unwrap(), expected);
}

#[test]
fn tans_lanes_consume_one_bit_per_state_for_equal_weights() {
    for width in 8..=11 {
        let mut bytes = tans_header(width, 65, 1 << (width - 1), 66);
        // The initial states are zero. Each of the next ten symbols
        // doubles its state and adds one bit from the appropriate end.
        let front = 0b10101u64 << (3 * width);
        let back = 0b01100u64 << (2 * width);
        bytes.extend(&front.to_le_bytes()[..(3 * width + 5).div_ceil(8) as usize]);
        bytes.extend(
            back.to_le_bytes()[..(2 * width + 5).div_ceil(8) as usize]
                .iter()
                .rev(),
        );
        let mut expected = vec![65; 10];
        expected.extend([2, 0, 3, 1, 2]);
        assert_eq!(tans(&bytes, 0, 15).unwrap(), expected);
        for cut in 0..bytes.len() {
            assert!(
                tans(&bytes[..cut], 12, 15).is_err(),
                "width {width}, cut {cut}"
            );
        }
    }
}

#[test]
fn excessive_rice_exponents_cannot_shift_a_weight_off_the_end() {
    let mut bytes = table(&[(0, 3), (1, 1), (0, 3), (1, 8), (0, 2), (1, 17), (1, 1)]);
    bytes.resize(16, 0);
    assert!(tans(&bytes, 8, 15).is_err());
}

fn sparse_huff(symbols: &[(u8, u8)]) -> Vec<u8> {
    let mut codes = vec![(0, 2), (symbols.len() as u32, 8), (4, 3)];
    for &(symbol, width) in symbols {
        codes.extend([(u32::from(symbol), 8), (u32::from(width - 1), 4)]);
    }
    table(&codes)
}

fn huff(bytes: &[u8], size: usize, streams: usize) -> Res<Vec<u8>> {
    let mut output_bytes = vec![222; size + 2];
    let mut core = Core::new(bytes, &mut output_bytes, &mut [], &mut [], 0, size);
    let used = core.decode_bytes_type12(input(0), bytes.len(), output(0), size, streams)?;
    assert_eq!(used, bytes.len());
    Ok(output_bytes)
}

#[test]
fn both_huffman_layouts_interleave_three_streams_in_wire_order() {
    for streams in [1, 2] {
        let mut bytes = sparse_huff(&[(65, 1), (66, 1)]);
        if streams == 2 {
            bytes.extend([5, 0, 0]);
        }
        for _ in 0..streams {
            bytes.extend([1, 0, 0x55, 0xaa, 255]);
        }
        let mut expected = b"BBAABB".repeat(4 * streams);
        expected.extend([222, 222]);
        assert_eq!(huff(&bytes, 24 * streams, streams).unwrap(), expected);
    }
}

#[test]
fn six_symbol_huffman_writes_leave_the_neighboring_table_intact() {
    // One symbol of each width through ten and two eleven-bit codes.
    let codes: Vec<_> = (1..=12u8).map(|v| (v, v.min(11))).collect();
    let mut bytes = sparse_huff(&codes);
    bytes.extend([3, 0]);
    bytes.extend([255; 9]); // each lane emits two eleven-bit symbols
    assert_eq!(
        huff(&bytes, 6, 1).unwrap(),
        [12, 12, 12, 12, 12, 12, 222, 222]
    );
}

#[test]
fn a_sparse_huffman_table_cannot_redeclare_a_symbol() {
    let mut bytes = sparse_huff(&[(65, 1), (65, 1)]);
    bytes.extend([1, 0, 0x55, 0xaa, 255]);
    assert!(huff(&bytes, 24, 1).is_err());
}

#[test]
fn oversubscribed_huffman_codes_are_rejected() {
    let mut bytes = sparse_huff(&[(65, 1), (66, 1), (67, 1)]);
    bytes.extend([1, 0, 0x55, 0xaa, 255]);
    assert!(huff(&bytes, 24, 1).is_err());
}

#[test]
fn huffman_splits_and_exact_stream_lengths_are_checked() {
    for split in [0, 1, 2, 3, 4, 255] {
        let mut bytes = sparse_huff(&[(65, 1), (66, 1)]);
        bytes.extend([split, 0, 0x55, 0xaa, 255]);
        for size in [24, 25] {
            assert_eq!(huff(&bytes, size, 1).is_ok(), split == 1 && size == 24);
        }
    }
}

#[test]
fn rice_quotients_cannot_carry_into_the_next_symbol() {
    for width in [255, 256, 257, 2047] {
        let mut data = vec![0; width / 8];
        data.push(0x80 >> (width % 8));
        data.push(0x80);
        let mut reader = BitReader2 {
            p: input(0),
            p_end: input(data.len()),
            bitpos: 0,
        };
        let mut core = Core::new(&data, &mut [], &mut [], &mut [], 0, 0);
        let mut values = [0; 2];
        let result = core.decode_golomb_rice_lengths(&mut values, &mut reader);
        if width == 255 {
            result.unwrap();
            assert_eq!(values, [255, 0]);
        } else {
            assert!(result.is_err(), "width {width}");
        }
    }
}

#[test]
fn expanded_rice_codes_must_fit_in_one_byte() {
    for count in 1..=3 {
        let mut reader = BitReader2 {
            p: input(0),
            p_end: input(4),
            bitpos: 0,
        };
        let mut core = Core::new(&[255; 4], &mut [], &mut [], &mut [], 0, 0);
        let mut values = [1 << (8 - count), 0];
        assert!(
            core.decode_golomb_rice_bits(&mut values, count, &mut reader)
                .is_err()
        );
    }
}

#[test]
fn a_dense_singleton_uses_the_declared_symbol_regardless_of_its_code_width() {
    // One symbol, a leading gap of one, and the predicted code length
    // of eight. No symbol payload follows the two Rice codes.
    let bytes = table(&[(2, 2), (0, 2), (0, 8), (1, 1), (3, 2), (0, 1)]);
    assert_eq!(huff(&bytes, 5, 1).unwrap(), [1, 1, 1, 1, 1, 222, 222]);
}

#[test]
fn interleaved_variable_width_huffman_codes_end_on_every_bit_boundary() {
    let codes: Vec<_> = (1..=12u8).map(|v| (v, v.min(11))).collect();
    for size in 1..=120 {
        let mut bytes = sparse_huff(&codes);
        let mut expected = Vec::new();
        let mut lanes = [vec![], vec![], vec![]];
        let mut used = [0; 3];
        for i in 0..size {
            let slot = i % 3;
            let symbol = 1 + ((i * 5 + size) % 12) as u8;
            expected.push(symbol);
            // Each width has a prefix of ones followed by a zero,
            // except for the last code, which is eleven ones.
            for j in 1..=symbol.min(11) {
                let bit = used[slot] % 8;
                if bit == 0 {
                    lanes[slot].push(0);
                }
                if j < symbol {
                    lanes[slot][used[slot] / 8] |= 1 << bit;
                }
                used[slot] += 1;
            }
        }
        bytes.extend((lanes[0].len() as u16).to_le_bytes());
        bytes.extend(&lanes[0]);
        bytes.extend(&lanes[2]);
        bytes.extend(lanes[1].iter().rev());
        expected.extend([222; 2]);
        assert_eq!(huff(&bytes, size, 1).unwrap(), expected, "size {size}");
    }
}

#[test]
fn every_rice_suffix_width_and_initial_alignment() {
    for width in 1..=3 {
        for start in 0..=7 {
            for count in 1..=24 {
                let mut fields = vec![(127, start)];
                let mut codes = Vec::new();
                let mut expected = Vec::new();
                for i in 0..count {
                    let value = (i as u8).wrapping_mul(47);
                    expected.push(value);
                    fields.push((u32::from(value) & ((1 << width) - 1), width));
                    codes.push(value >> width);
                }
                let data = table(&fields);
                let mut core = Core::new(&data, &mut [], &mut [], &mut [], 0, 0);
                let mut br = BitReader2 {
                    p: input(0),
                    p_end: input(data.len()),
                    bitpos: start as u32,
                };
                core.decode_golomb_rice_bits(&mut codes, width, &mut br)
                    .unwrap();
                assert_eq!(codes, expected);
                assert_eq!(br.p.index * 8 + br.bitpos as usize, start + count * width);
            }
        }
    }
}
