#![forbid(unsafe_code)]

use super::support::{Rig, fragment};
use vrf_base::{MAX_ACTIVE_CHANNELS, MAX_ACTIVE_PARTIAL_BUNCHES, MAX_ARCHIVE_FSTRING_BYTES};
use vrf_net::{BunchHeader, PacketReadResult, PartialPayloadReason as Reason, RawPacketReader};
use vrf_testkit::packet::{Bunch, packet};
use vrf_testkit::schema::Name;
use vrf_testkit::{BitBuf, BitWrite, pack};

fn one(raw: &mut RawPacketReader, id: i32, b: &Bunch) -> BunchHeader {
    let mut result = None;
    let report = raw.read_packet(&b.packet(), id, |h, span| {
        assert_eq!(span.bit_len(), b.payload.len() as u64);
        assert_eq!(span.to_vec(), pack(&b.payload));
        assert_eq!(span.start_bit(), h.payload_bit_offset as u64);
        result = Some(*h);
    });
    assert!(!report.is_malformed);
    assert_eq!(report.bunch_count, 1);
    let h = result.unwrap();
    assert_eq!(
        report.partial_error_count,
        u32::from(h.partial_error.is_some())
    );
    assert_eq!(report.channel_limit_count, u32::from(h.channel_limit_error));
    h
}

#[test]
fn sentinel_is_per_packet_and_bad_suffix_keeps_the_complete_prefix() {
    let mut raw = RawPacketReader::new();
    for bytes in [&[][..], &[1]] {
        assert_eq!(
            raw.read_packet(bytes, 0, |_, _| panic!()),
            PacketReadResult::default()
        );
    }
    for (bytes, lost) in [(&[0][..], 8), (&[1, 0], 16), (&[2], 1), (&[0xff], 7)] {
        let result = raw.read_packet(bytes, 0, |_, _| panic!());
        assert_eq!(
            result,
            PacketReadResult {
                is_malformed: true,
                malformed_bits: lost,
                ..Default::default()
            }
        );
    }

    let head = Bunch::new(7, [false, true, true]);
    let tail = Bunch::new(7, [true; 71]);
    let mut prefix = BitBuf::new();
    head.write_to(&mut prefix);
    let mut wire = prefix.clone();
    tail.write_to(&mut wire);
    for n in prefix.len() + 1..wire.len() {
        let mut raw = RawPacketReader::new();
        let report = raw.read_packet(&wire[..n].to_vec().terminated(), 9, |h, span| {
            assert_eq!(h.channel_sequence, 1);
            assert_eq!(span.to_vec(), [6]);
        });
        assert_eq!(report.bunch_count, 1);
        assert!(report.is_malformed);
        assert_eq!(report.malformed_bits, (n - prefix.len()) as u64);
        assert_eq!(one(&mut raw, 10, &tail).channel_sequence, 2);
    }
}

#[test]
fn names_and_extension_flags_keep_unaligned_payload_boundaries() {
    let mut bunches = Vec::new();
    for (index, name) in [
        Name::text("Channel"),
        Name::Text(String::new(), -4),
        Name::Index(u32::MAX),
        Name::Index(0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut b = Bunch::new([3, 255, 16_384, u32::MAX][index], vec![true; index * 9 + 1]);
        b.name = name;
        b.open = index == 0;
        b.reliable = index != 0;
        b.paused = index & 1 != 0;
        b.package_map = index & 2 != 0;
        b.must_map = !b.package_map;
        b.valorant_bit = true;
        bunches.push(b);
    }
    let data = packet(&bunches);
    let mut index = 0;
    let mut wire = BitBuf::new();
    let result = RawPacketReader::new().read_packet(&data, -5, |h, span| {
        let expected = &bunches[index];
        expected.write_to(&mut wire);
        assert_eq!(h.packet_id, -5);
        assert_eq!(h.channel_index, expected.channel);
        assert_eq!(h.open, expected.open);
        assert_eq!(h.reliable, expected.reliable);
        assert_eq!(h.replication_paused, expected.paused);
        assert_eq!(h.has_package_map_exports, expected.package_map);
        assert_eq!(h.has_must_be_mapped_guids, expected.must_map);
        assert_eq!(
            h.payload_bit_offset as usize,
            wire.len() - expected.payload.len()
        );
        assert!(std::ptr::eq(span.data(), data.as_slice()));
        assert_eq!(span.to_vec(), pack(&expected.payload));
        index += 1;
    });
    assert_eq!(result.bunch_count, 4);
    assert_eq!(index, 4);
    assert!(!result.is_malformed);
}

#[test]
fn inline_names_validate_encoding_and_byte_budget_before_number() {
    // The name starts at a byte boundary for this reliable, one-byte
    // channel header. Probing directly bypasses the frame's packet cap.
    fn read_name(units: i32, body: &[u8]) -> bool {
        let mut header = BitBuf::new();
        header.bit(false).bit(false).bit(true).int_packed(7);
        header.extend_bits(&[false; 5]);
        let mut bytes = pack(&header);
        bytes.extend(units.to_le_bytes());
        bytes.extend(body);
        bytes.extend(42_i32.to_le_bytes());
        bytes.extend((1_u16 << 14).to_le_bytes());
        let result = RawPacketReader::new().read_packet(&bytes, 0, |h, span| {
            assert_eq!(h.channel_index, 7);
            assert_eq!(span.bit_len(), 0);
        });
        assert_eq!(result.bunch_count, u32::from(!result.is_malformed));
        !result.is_malformed
    }

    let cap = MAX_ARCHIVE_FSTRING_BYTES as usize;
    let bytes = vec![b'x'; cap + 2];
    assert!(read_name(cap as i32, &bytes[..cap]));
    assert!(!read_name(cap as i32 + 1, &bytes[..=cap]));
    assert!(read_name(-(cap as i32 / 2), &bytes[..cap]));
    assert!(!read_name(-(cap as i32 / 2) - 1, &bytes));
    assert!(!read_name(i32::MIN, &[]));
    assert!(!read_name(-1, &[0x00, 0xd8]));
    assert!(read_name(-2, &[0x00, 0xd8, 0x00, 0xdc]));
    assert!(!read_name(1, &[0xff]));
}

#[test]
fn only_dormancy_retains_the_reliable_counter() {
    for code in 0..15 {
        let mut raw = RawPacketReader::new();
        let b = Bunch::new(7, []);
        let mut other = Bunch::new(0xffff_ff01, []);
        assert_eq!(one(&mut raw, 1, &b).channel_sequence, 1);
        assert_eq!(one(&mut raw, 2, &other).channel_sequence, 1);
        other.reliable = false;
        assert_eq!(one(&mut raw, 3, &other).channel_sequence, 0);
        let last = one(&mut raw, 4, &Bunch::close(7, code));
        assert!(last.close);
        assert_eq!(last.close_reason, code as u8);
        assert_eq!(last.dormant, code == 1);
        assert_eq!(last.channel_sequence, 2);
        assert_eq!(
            one(&mut raw, 5, &b).channel_sequence,
            if code == 1 { 3 } else { 1 }
        );
        other.reliable = true;
        assert_eq!(one(&mut raw, 6, &other).channel_sequence, 2);
    }
}

#[test]
fn advisory_tracking_never_confuses_sequence_with_payload_validity() {
    let mut raw = RawPacketReader::new();
    let first = fragment(7, true, false, &[true]);
    let last = fragment(7, false, true, &[]);
    assert_eq!(
        one(&mut raw, 1, &last).partial_error,
        Some(Reason::MissingInitial)
    );
    assert_eq!(one(&mut raw, 2, &first).partial_error, None);
    assert_eq!(
        one(&mut raw, 3, &first).partial_error,
        Some(Reason::OverlappingInitial)
    );
    assert!(one(&mut raw, 33, &last).partial_completed);
    one(&mut raw, 34, &first);
    assert!(raw.read_packet(&[0], 35, |_, _| panic!()).is_malformed);
    assert_eq!(
        one(&mut raw, 36, &last).partial_error,
        Some(Reason::MismatchedContinuation)
    );
    assert_eq!(
        one(&mut raw, 37, &last).partial_error,
        Some(Reason::MissingInitial)
    );

    let mut rig = Rig::default();
    rig.packet(&first.packet());
    assert_eq!(rig.trace.partials[0].reason, "non_byte_aligned_fragment");
}

#[test]
fn reliable_and_advisory_limits_are_independent_and_release_after_close() {
    let mut raw = RawPacketReader::new();
    for channel in 0..MAX_ACTIVE_CHANNELS as u32 {
        let h = one(&mut raw, 0, &Bunch::new(channel, []));
        assert!(!h.channel_limit_error);
    }
    let mut newcomer = fragment(u32::MAX, true, false, &[]);
    let refused = one(&mut raw, 1, &newcomer);
    assert!(refused.channel_limit_error);
    assert_eq!(refused.channel_sequence, 1);
    assert!(refused.partial_error.is_none());
    one(&mut raw, 2, &Bunch::close(511, 1));
    assert!(one(&mut raw, 3, &newcomer).channel_limit_error);
    one(&mut raw, 4, &Bunch::close(511, 0));
    assert!(!one(&mut raw, 5, &newcomer).channel_limit_error);
    for channel in 1..MAX_ACTIVE_PARTIAL_BUNCHES as u32 {
        let mut b = fragment(channel, true, false, &[]);
        b.reliable = false;
        assert_eq!(one(&mut raw, 6, &b).partial_error, None);
    }
    newcomer.reliable = false;
    newcomer.channel = 0;
    assert_eq!(
        one(&mut raw, 7, &newcomer).partial_error,
        Some(Reason::ActiveStateLimit)
    );
    let mut instant = newcomer.clone();
    instant.partial = Some((true, true));
    assert!(one(&mut raw, 8, &instant).partial_completed);
    one(&mut raw, 9, &Bunch::close(u32::MAX, 0));
    assert_eq!(one(&mut raw, 10, &newcomer).partial_error, None);
}
