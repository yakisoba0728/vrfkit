use super::*;

// Synthetic raw entropy tables for one 128-byte sub-block. The first
// eight bytes seed the history, one command repeats it for 112 bytes
// and the remaining eight bytes are implicit literals.
const SEED: &[u8; 8] = b"abcdefgh";
const TAIL: &[u8; 8] = b"ABCDEFGH";

#[test]
fn every_recent_match_selector_promotes_in_order() {
    fn check<const N: usize>() {
        let mut recent: [i32; N] = std::array::from_fn(|i| -8 - i as i32);
        let mut expected = recent.to_vec();
        let mut offsets = vec![-30, -40].into_iter();
        for index in (0..=N).chain((0..=N).rev()) {
            let selected = if index == N {
                expected.pop();
                *offsets.as_slice().first().expect("fresh offset")
            } else {
                expected.remove(index)
            };
            expected.insert(0, selected);
            lz::select_offset(&mut recent, index, &mut offsets).expect("valid selector");
            assert_eq!(recent.as_slice(), expected);
        }
        for index in [N, N + 1] {
            assert!(lz::select_offset(&mut recent, index, &mut offsets).is_err());
            assert_eq!(recent.as_slice(), expected);
        }
    }
    check::<3>();
    check::<7>();
}

#[derive(Clone, Copy, Debug)]
enum Offset {
    Recent,
    Missing,
    Packed,
    Scaled(u8),
    Zero,
}

fn raw(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend([0, 0, bytes.len() as u8]);
    out.extend(bytes);
}

fn block(leviathan: bool, mode: u8, offset: Offset, tail: &[u8], lane: Option<usize>) -> Vec<u8> {
    let mut bytes = SEED.to_vec();
    let command = match (leviathan, offset) {
        (true, Offset::Recent) => 7,
        (true, _) => 0xe7,
        (false, Offset::Recent) => 0x3c,
        (false, _) => 0xfc,
    };
    if !leviathan {
        raw(&mut bytes, tail);
        raw(&mut bytes, &[command]);
    }

    match offset {
        Offset::Recent | Offset::Missing => raw(&mut bytes, &[]),
        Offset::Packed => raw(&mut bytes, &[0]),
        Offset::Scaled(factor) => {
            bytes.push(127 + factor);
            raw(&mut bytes, &[8 / factor]);
            if factor != 1 {
                raw(&mut bytes, &[0]);
            }
        }
        Offset::Zero => {
            bytes.push(128);
            raw(&mut bytes, &[0]);
        }
    }
    raw(&mut bytes, &[if leviathan { 103 } else { 95 }]);
    if leviathan {
        raw(&mut bytes, tail);
        if let Some(lane) = lane {
            bytes.extend([0x83, 0x80]);
            for i in 0..8 {
                raw(
                    &mut bytes,
                    if i == lane {
                        std::slice::from_ref(&command)
                    } else {
                        &[]
                    },
                );
            }
        } else {
            raw(&mut bytes, &[command]);
        }
    }
    if matches!(offset, Offset::Packed | Offset::Scaled(1)) {
        bytes.push(0);
    }
    bytes.push(0x80); // no extended lengths
    let mut chunk = vec![0x80 | mode << 3, 0, bytes.len() as u8];
    chunk.extend(bytes);
    chunk
}

fn decode(leviathan: bool, bytes: &[u8]) -> Res<[u8; 128]> {
    let mut out = [0xff; 128];
    let (mut scratch, mut tmp) = ([0; 512], [0; 512]);
    let mut core = Core::new(bytes, &mut out, &mut scratch, &mut tmp, 0, 128);
    let used = if leviathan {
        core.decode_quantum(Leviathan)?
    } else {
        core.decode_quantum(Kraken)?
    };
    assert_eq!(used, bytes.len());
    Ok(out)
}

#[test]
fn recent_and_explicit_offsets_reproduce_the_seed() {
    for leviathan in [false, true] {
        for offset in [
            Offset::Recent,
            Offset::Packed,
            Offset::Scaled(1),
            Offset::Scaled(2),
            Offset::Scaled(4),
        ] {
            for mode in [0, 1] {
                let tail = if mode == 0 { &[0; 8] } else { TAIL };
                let bytes = block(leviathan, mode, offset, tail, None);
                let result = decode(leviathan, &bytes).expect("valid tables");
                assert_eq!(&result[..120], SEED.repeat(15));
                assert_eq!(&result[120..], if mode == 0 { SEED } else { TAIL });
            }
        }
    }
}

#[test]
fn a_new_match_cannot_borrow_an_absent_kraken_offset() {
    assert!(decode(false, &block(false, 1, Offset::Missing, TAIL, None)).is_err());
}

#[test]
fn a_new_match_cannot_borrow_an_absent_leviathan_offset() {
    assert!(decode(true, &block(true, 1, Offset::Missing, TAIL, None)).is_err());
}

#[test]
fn explicit_zero_is_not_match_history() {
    for leviathan in [false, true] {
        assert!(decode(leviathan, &block(leviathan, 1, Offset::Zero, TAIL, None)).is_err());
    }
}

#[test]
fn leviathan_checks_implicit_literals_against_their_own_table() {
    for tail in [&TAIL[..7], &b"ABCDEFGHI"[..]] {
        assert!(decode(true, &block(true, 1, Offset::Recent, tail, None)).is_err());
    }
}

#[test]
fn leviathan_cannot_take_a_command_from_a_neighboring_lane() {
    let valid = block(true, 1, Offset::Recent, TAIL, Some(0));
    assert!(decode(true, &valid).is_ok());
    for lane in 1..8 {
        let misplaced = block(true, 1, Offset::Recent, TAIL, Some(lane));
        assert!(decode(true, &misplaced).is_err(), "lane {lane}");
    }
}

// The command emits a short or extended literal run, then repeats
// history until the final eight literals. All six routes yield the
// same output while taking bytes from different positions and lanes.
fn split_literals(mode: u8, prefix: usize, displace: bool) -> Vec<u8> {
    let mut bytes = SEED.to_vec();
    raw(&mut bytes, &[]);
    let mut lengths = Vec::new();
    if prefix >= 3 {
        lengths.push((prefix - 3) as u8);
    }
    lengths.push((103 - prefix) as u8);
    raw(&mut bytes, &lengths);
    let count = [1, 1, 2, 4, 16, 16][mode as usize];
    let mut streams = vec![Vec::new(); count];
    for run in [8..8 + prefix, 120..128] {
        for (i, at) in run.enumerate() {
            let index = match mode {
                0 | 1 => 0,
                2 => usize::from(i == 0),
                4 => usize::from(SEED[(at - 1) & 7] >> 4),
                _ => at % count,
            };
            let byte = if matches!(mode, 1 | 4) {
                SEED[at & 7]
            } else {
                0
            };
            streams[index].push(byte);
        }
    }
    if displace {
        let lane = streams
            .iter()
            .position(|v| !v.is_empty())
            .expect("literals");
        let value = streams[lane].pop().expect("one literal");
        streams[(lane + 1) % count].push(value);
    }
    if count == 1 {
        raw(&mut bytes, &streams[0]);
    } else {
        bytes.push(0x80);
        for stream in streams {
            bytes.extend([0x80, stream.len() as u8]);
            bytes.extend(stream);
        }
    }
    raw(&mut bytes, &[7 | (prefix.min(3) as u8) << 3]);
    bytes.push(0x80);
    let mut chunk = vec![0x80 | mode << 3, 0, bytes.len() as u8];
    chunk.extend(bytes);
    chunk
}

#[test]
fn every_leviathan_literal_mode_consumes_only_its_declared_streams() {
    for mode in 0..=5 {
        for prefix in [0, 1, 2, 3, 9] {
            let good = split_literals(mode, prefix, false);
            assert_eq!(
                decode(true, &good)
                    .expect("valid literal streams")
                    .as_slice(),
                SEED.repeat(16),
                "mode {mode}, prefix {prefix}"
            );
        }
    }
}

#[test]
fn misplaced_leviathan_literals_cannot_be_read_from_the_next_lane() {
    for mode in 2..=5 {
        for prefix in [0, 1, 2, 3, 9] {
            let bad = split_literals(mode, prefix, true);
            assert!(decode(true, &bad).is_err(), "mode {mode}, prefix {prefix}");
        }
    }
}

#[test]
fn both_small_block_decoders_preserve_their_final_states() {
    let mut out = [255; 5];
    let mut state = BitknitState::new();
    let sample = [0x10, 0x04, 0x10, 0, 0xcd, 0xab, 0x34, 0x12];
    let mut decoder = Bitknit::new(&sample, &mut out, &mut state, 0);
    assert_eq!(decoder.decode().unwrap(), sample.len());
    assert_eq!(out, [65, 0xcd, 0xab, 0x34, 0x12]);

    let mut out = [255; 9];
    let mut state = LznaState::new();
    let sample = [1, 2, 0xab, 0xcd, 0x12, 0x34];
    let mut decoder = Lzna::new(&sample, &mut out, 0);
    assert_eq!(decoder.decode_quantum(&mut state).unwrap(), sample.len());
    assert_eq!(out, [0, 2, 0, 0, 0, 0xab, 0xcd, 0x12, 0x34]);
}

#[test]
fn a_short_lzna_quantum_cannot_subtract_the_final_states() {
    let mut out = [255; 9];
    for size in 0..9 {
        let mut state = LznaState::new();
        let sample = [1, 2, 0xab, 0xcd, 0x12, 0x34];
        let mut decoder = Lzna::new(&sample, &mut out[..size], 0);
        assert!(decoder.decode_quantum(&mut state).is_err());
    }
}

#[test]
fn lzna_rejects_an_oversized_initial_state() {
    for nibble in 9..=15 {
        let mut state = LznaState::new();
        let sample = [nibble << 4, 2];
        let mut out = [0; 9];
        let mut decoder = Lzna::new(&sample, &mut out, 0);
        assert!(decoder.decode_quantum(&mut state).is_err());
    }
}

#[test]
fn lzna_cannot_discard_the_high_four_bits_of_a_long_state() {
    let mut state = LznaState::new();
    let sample = [0x81, 0x10, 0, 0, 0, 0, 0, 0, 0, 2, 0xab, 0xcd, 0x12, 0x34];
    let mut out = [0; 9];
    let mut decoder = Lzna::new(&sample, &mut out, 0);
    assert!(decoder.decode_quantum(&mut state).is_err());
}

#[test]
fn small_block_matches_agree_with_bytewise_repetition() {
    let seed: [u8; 40] = std::array::from_fn(|i| i as u8);
    for dst in 1..=seed.len() {
        for distance in 1..=dst {
            for len in 0..=seed.len() - dst {
                let mut expected = seed;
                for i in dst..dst + len {
                    expected[i] = expected[i - distance];
                }
                let mut out = seed;
                repeat_match(&mut out, dst, distance, len).unwrap();
                assert_eq!(out, expected);
            }
        }
    }
    for (dst, distance, len) in [
        (3, 0, 1),
        (3, 4, 2),
        (10, 1, 31),
        (usize::MAX, 1, 1),
        (1, 1, usize::MAX),
    ] {
        let mut out = seed;
        assert!(repeat_match(&mut out, dst, distance, len).is_err());
        assert_eq!(out, seed);
    }
}
