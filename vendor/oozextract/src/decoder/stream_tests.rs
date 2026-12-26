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
