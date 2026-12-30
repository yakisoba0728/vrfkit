#![forbid(unsafe_code)]

use super::*;
use vrf_testkit::packet::Bunch;
use vrf_testkit::{BitBuf, BitWrite, pack};

#[test]
fn extension_bit_is_distinct_from_both_partial_boundary_bits() {
    // A nameless, unreliable bunch on channel 5. The partial tag is bit
    // 13. The fourteen payload-length bits are zero, then the sentinel.
    for flags in 0..8u32 {
        let word = (10 << 3) | (1 << 13) | (flags << 14) | (1 << 31);
        let report = RawPacketReader::new().read_packet(&word.to_le_bytes(), 41, |h, span| {
            assert_eq!(h.channel_index, 5);
            assert_eq!(h.channel_sequence, 41);
            assert!(h.partial);
            assert_eq!(h.partial_initial, flags & 2 != 0);
            assert_eq!(h.partial_final, flags & 4 != 0);
            assert_eq!(h.payload_bit_offset, 31);
            assert!(span.is_empty());
        });
        assert_eq!(report.bunch_count, 1);
        assert!(!report.is_malformed);
    }
}

#[test]
fn following_bytes_never_complete_a_truncated_bunch_header() {
    for channel in [127, 128, 16383] {
        for reliable in [false, true] {
            let mut bunch = Bunch::new(channel, vec![true; 72]);
            bunch.reliable = reliable;
            for offset in 0..8 {
                let mut bits = vec![false; offset];
                bunch.write_to(&mut bits);
                let data = pack(&bits);
                for end in 0..=bits.len() - offset - 72 {
                    let span = BitSpan::new(&data, offset as u64, end as u64).unwrap();
                    let mut fast = span.cursor();
                    let mut slow = fast.clone();
                    let mut a = BunchHeader::default();
                    let mut b = a;
                    let seen = a.read(&mut fast);
                    let expected = b.general(&mut slow);
                    if expected.is_ok() {
                        b.payload_bit_offset = slow.bit_pos() as i64;
                    }
                    assert_eq!(seen, expected);
                    assert_eq!(fast.bit_pos(), slow.bit_pos());
                    assert_eq!(a, b);
                }
            }
        }
    }
}

#[test]
fn fast_and_general_headers_match_at_each_alignment() {
    for channel in [0, 1, 127, 128, 4321, 16383, 16384, u32::MAX] {
        for flags in 0..32 {
            let mut bunch = Bunch::new(channel, vec![true; 59]);
            bunch.reliable = flags & 1 != 0;
            bunch.paused = flags & 2 != 0;
            bunch.valorant_bit = flags & 4 != 0;
            bunch.package_map = flags & 8 != 0;
            bunch.must_map = flags & 16 != 0;
            for offset in 0..8 {
                let mut bits = vec![true; offset];
                bunch.write_to(&mut bits);
                let bytes = pack(&bits);
                let mut fast = BitSpan::new(&bytes, offset as u64, (bits.len() - offset) as u64)
                    .unwrap()
                    .cursor();
                let mut slow = fast.clone();
                let mut a = BunchHeader {
                    packet_id: 47,
                    ..Default::default()
                };
                let mut b = a;
                a.read(&mut fast).unwrap();
                b.general(&mut slow).unwrap();
                b.payload_bit_offset = slow.bit_pos() as i64;
                assert_eq!(a, b);
                assert_eq!(fast.remaining(), 59);
                assert_eq!(a.channel_index, channel);
            }
        }
    }
}

#[test]
fn short_unreliable_bunch_checks_the_entire_packet_extent() {
    let mut raw = RawPacketReader::new();
    for channel in [0, 71, 127] {
        for flags in 0..16 {
            for len in [0, 1, 2, 7, 8, 15, 16, 55, 16383] {
                let mut bunch = Bunch::new(channel, vec![true; len]);
                bunch.reliable = false;
                bunch.paused = flags & 1 != 0;
                bunch.package_map = flags & 2 != 0;
                bunch.must_map = flags & 4 != 0;
                bunch.valorant_bit = flags & 8 != 0;
                let mut wire = BitBuf::new();
                bunch.write_to(&mut wire);
                let bytes = wire.terminated();
                let mut expected = BunchHeader {
                    packet_id: 19,
                    ..Default::default()
                };
                let mut cursor = Cursor::with_bit_len(&bytes, wire.len() as u64).unwrap();
                expected.general(&mut cursor).unwrap();
                expected.payload_bit_offset = cursor.bit_pos() as i64;
                assert_eq!(expected.payload_bit_offset, 29);
                let report = raw.read_packet(&bytes, 19, |h, span| {
                    assert_eq!(*h, expected);
                    assert_eq!(span.start_bit(), 29);
                    assert_eq!(span.bit_len(), len as u64);
                    assert_eq!(span.to_vec(), pack(&bunch.payload));
                });
                assert_eq!(report.bunch_count, 1);
                assert!(!report.is_malformed);

                // One residual bit belongs to a new, truncated header.
                wire.bit(true);
                let report = raw.read_packet(&wire.terminated(), 19, |h, _| {
                    assert_eq!(*h, expected);
                });
                assert_eq!(report.bunch_count, 1);
                assert!(report.is_malformed);
                assert_eq!(report.malformed_bits, 1);
            }
        }
    }
}

#[test]
fn sequence_overflow_stays_refused_until_destroying_close() {
    let mut source = RawPacketReader::new();
    *source.reliable.admit(17).unwrap() = i32::MAX;
    for close in [None, Some(1), Some(0)] {
        let mut b = Bunch::new(17, BitBuf::new());
        b.close = close;
        let result = source.read_packet(&b.packet(), 8, |h, _| {
            assert!(h.channel_limit_error);
            assert_eq!(h.channel_sequence, i32::MAX);
        });
        assert_eq!(result.channel_limit_count, 1);
    }
    source.read_packet(&Bunch::new(17, BitBuf::new()).packet(), 9, |h, _| {
        assert_eq!(h.channel_sequence, 1);
        assert!(!h.channel_limit_error);
    });
}

#[test]
fn overrun_cannot_advance_reliable_sequence() {
    let mut raw = RawPacketReader::new();
    let b = Bunch::new(13, vec![true; 6]);
    let mut wire = BitBuf::new();
    b.write_to(&mut wire);
    wire.pop();
    let report = raw.read_packet(&wire.terminated(), 1, |_, _| panic!("bad extent"));
    assert!(report.is_malformed);
    assert!(raw.reliable.get_mut(13).is_none());
    raw.read_packet(&b.packet(), 2, |h, _| assert_eq!(h.channel_sequence, 1));
}

#[test]
fn sequence_does_not_wrap_or_repeat_on_reliable_channels() {
    for reliable in [true, false] {
        let mut h = BunchHeader {
            channel_sequence: i32::MAX,
            reliable,
            ..Default::default()
        };
        let mut seq = Sequence::start(&h);
        assert_eq!(seq.follows(&h), !reliable);
        h.channel_sequence = i32::MIN;
        assert!(!seq.follows(&h));
        seq.interrupt();
        assert!(!seq.follows(&h));
    }
}
