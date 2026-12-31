#![forbid(unsafe_code)]

use vrf_base::{
    Cursor, MAX_ACTIVE_CHANNELS, MAX_ACTIVE_PARTIAL_BUNCHES, MAX_BUFFERED_PARTIAL_BITS,
    MAX_PACKET_SIZE_BYTES, MAX_SINGLE_PARTIAL_BITS,
};
use vrf_net::{
    BlockDecision, BlockEvent, FieldSink, FrameError, PartialPayloadReason, RawPacketReader,
    ReplicationReader, parse_rep_layout, walk_demo_frames,
};
use vrf_records::Registry;
use vrf_testkit::{
    BitBuf, BitWrite, Build, actor::Actor, container::DEFAULT_FLAGS, frame::Frame, pack,
    packet::Bunch,
};

#[test]
fn frame_sizes_are_checked_before_the_packet_callback() {
    let limit = MAX_PACKET_SIZE_BYTES;
    assert_eq!(limit, 2048);
    for size in [i32::MIN, -1, limit - 1, limit, limit + 1, i32::MAX] {
        let packet = vec![1; limit as usize];
        let mut frame = Frame::new(0.5).packet(packet).encode();
        // Compact termination is a zero level index and a zero packet size.
        let at = frame.len() - 5 - limit as usize - 4;
        frame[at..at + 4].copy_from_slice(&size.to_le_bytes());
        if size == limit - 1 {
            frame.remove(at + 4);
        }
        let mut delivered = 0;
        let result = walk_demo_frames(&frame, DEFAULT_FLAGS, &mut Registry::new(), |p, _| {
            assert_eq!(p.data.len(), size as usize);
            delivered += 1;
        });
        match size {
            ..0 => assert!(matches!(result, Err(FrameError::NegativePacketSize { .. }))),
            n if n > limit => assert!(matches!(result, Err(FrameError::PacketTooLarge { .. }))),
            _ => assert_eq!(result.unwrap().packets, 1),
        }
        assert_eq!(delivered, usize::from((1..=limit).contains(&size)));
    }
}

#[test]
fn a_packet_sentinel_never_completes_an_incomplete_bunch() {
    for channel in [1, 128, u32::MAX] {
        let mut bits = BitBuf::new();
        Bunch::new(channel, vec![true; 119]).write_to(&mut bits);
        for cut in 1..=bits.len() {
            let bytes = pack(bits[..cut].to_vec().bit(true));
            let mut count = 0;
            let result = RawPacketReader::new().read_packet(&bytes, 0, |header, span| {
                assert_eq!(header.channel_index, channel);
                assert_eq!(span.bit_len(), 119);
                count += 1;
            });
            assert_eq!(result.is_malformed, cut < bits.len(), "cut={cut}");
            assert_eq!(count, usize::from(cut == bits.len()));
        }
    }
}

#[derive(Default)]
struct Properties(Vec<(u32, u32)>);

impl FieldSink for Properties {
    fn on_field(&mut self, handle: u32, bits: u32, input: Cursor<'_>) {
        assert_eq!(input.remaining(), u64::from(bits));
        self.0.push((handle, bits));
    }

    fn on_rpc(&mut self, _: u32, _: u32, _: Cursor<'_>) {
        panic!("unexpected RPC in a property stream");
    }
}

#[test]
fn oversized_field_windows_preserve_only_the_complete_prefix() {
    for width in [0, 1, 64, 65, 4096, u32::MAX] {
        let mut layout = vec![false];
        layout.field(3, &[true, false]);
        let start = layout.len();
        layout.int_packed(1).int_packed(width);
        if width <= 65 {
            layout.repeat(true, width as usize).int_packed(0);
        }
        let (bytes, bits) = layout.finish();
        let mut cursor = Cursor::with_bit_len(&bytes, bits.into()).unwrap();
        let mut sink = Properties::default();
        let result = parse_rep_layout(&mut cursor, &mut sink).unwrap();
        if width <= 65 {
            assert_eq!(result, (2, 0));
            assert_eq!(sink.0, [(3, 2), (0, width)]);
        } else {
            assert_eq!(result, (1, (layout.len() - start) as u64));
            assert_eq!(sink.0, [(3, 2)]);
        }
        assert!(cursor.at_end());
    }
}

fn fragment(channel: u32, first: bool, last: bool, bits: usize) -> Bunch {
    let mut part = Bunch::new(channel, vec![true; bits]);
    part.partial = Some((first, last));
    part
}

#[test]
fn active_limits_are_independent_and_release_on_close() {
    assert_eq!(
        (MAX_ACTIVE_CHANNELS, MAX_ACTIVE_PARTIAL_BUNCHES),
        (4096, 4096)
    );
    let mut reader = RawPacketReader::new();
    let mut push = |b: Bunch| reader.read_packet(&b.packet(), 0, |_, _| {});
    for channel in 0..MAX_ACTIVE_CHANNELS as u32 {
        assert_eq!(push(Bunch::new(channel, [])).channel_limit_count, 0);
    }
    assert_eq!(push(Bunch::new(u32::MAX, [])).channel_limit_count, 1);
    push(Bunch::close(0, 1));
    assert_eq!(push(Bunch::new(u32::MAX, [])).channel_limit_count, 1);
    push(Bunch::close(0, 0));
    assert_eq!(push(Bunch::new(u32::MAX, [])).channel_limit_count, 0);

    let unreliable = |channel| {
        let mut part = fragment(channel, true, false, 8);
        part.reliable = false;
        part
    };
    for channel in 1..=MAX_ACTIVE_PARTIAL_BUNCHES as u32 {
        assert_eq!(push(unreliable(channel)).partial_error_count, 0);
    }
    assert_eq!(push(unreliable(0)).partial_error_count, 1);
    push(Bunch::close(1, 1));
    assert_eq!(push(unreliable(0)).partial_error_count, 1);
    push(Bunch::close(1, 0));
    assert_eq!(push(unreliable(0)).partial_error_count, 0);
}

struct Assembly {
    net: ReplicationReader,
    registry: Registry,
    rejected: Vec<(u32, PartialPayloadReason, u64)>,
}

impl Assembly {
    fn new() -> Self {
        Self {
            net: ReplicationReader::new(Build::V1311.branch()).unwrap(),
            registry: Registry::new(),
            rejected: Vec::new(),
        }
    }

    fn send(&mut self, packet: &[u8]) {
        let id = self.net.stats().packets as i32;
        self.net
            .process_packet(
                packet,
                id,
                &mut self.registry,
                &mut |event: BlockEvent<'_>, _: &Registry| {
                    if let BlockEvent::RejectedPartial(row) = event {
                        self.rejected.push((
                            row.header.channel_index,
                            row.reason,
                            row.payload.bit_len(),
                        ));
                    }
                    Ok::<_, ()>(BlockDecision::Continue)
                },
            )
            .unwrap();
    }

    fn fill(&mut self, channel: u32) {
        const PART: usize = 1024 * 8;
        self.send(&fragment(channel, true, false, PART).packet());
        let middle = fragment(channel, false, false, PART).packet();
        for _ in 1..MAX_SINGLE_PARTIAL_BITS / PART {
            self.send(&middle);
        }
    }
}

#[test]
fn one_excess_bit_rejects_both_windows_and_releases_the_partial() {
    assert_eq!(MAX_SINGLE_PARTIAL_BITS, 256 * 1024 * 8);
    let mut input = Assembly::new();
    input.fill(10);
    assert!(input.rejected.is_empty());
    input.send(&fragment(10, false, true, 1).packet());
    let limit = PartialPayloadReason::BufferedBitsLimit;
    assert_eq!(
        input.rejected,
        [(10, limit, MAX_SINGLE_PARTIAL_BITS as u64), (10, limit, 1)]
    );
    input.fill(10);
    input.send(&fragment(10, false, true, 0).packet());
    input.net.finish();
    let stats = input.net.stats();
    assert_eq!(stats.partial_completed, 1);
    assert_eq!(stats.partial_resource_limit_failures, 1);
    assert_eq!(stats.skipped_bits, MAX_SINGLE_PARTIAL_BITS as u64 + 1);
    assert_eq!(stats.unfinished_partials, 0);
}

#[test]
fn aggregate_bytes_are_charged_across_channels_and_released_exactly_once() {
    assert_eq!(MAX_BUFFERED_PARTIAL_BITS, 64 * 1024 * 1024 * 8);
    let mut input = Assembly::new();
    let channels = (MAX_BUFFERED_PARTIAL_BITS / MAX_SINGLE_PARTIAL_BITS) as u32;
    for channel in 0..channels {
        input.fill(channel);
    }
    assert!(input.rejected.is_empty());
    let extra = fragment(channels, true, false, 8).packet();
    input.send(&extra);
    // Dormancy retains the pending chain. Destruction must release exactly
    // its own charge. Refill that channel and prove the next byte is refused.
    input.send(&Bunch::close(1, 1).packet());
    input.send(&extra);
    input.send(&Bunch::close(1, 0).packet());
    input.fill(1);
    input.send(&extra);
    let full = (channels, PartialPayloadReason::BufferedBitsLimit, 8);
    let dropped = (
        1,
        PartialPayloadReason::ChannelClosed,
        MAX_SINGLE_PARTIAL_BITS as u64,
    );
    assert_eq!(input.rejected, [full, full, dropped, full]);
    input.send(&fragment(0, false, true, 0).packet());
    input.send(&extra);
    assert_eq!(input.rejected.len(), 4);
    input.net.finish();
    input.net.finish();
    let stats = input.net.stats();
    assert_eq!(stats.partial_resource_limit_failures, 3);
    assert_eq!(stats.partial_channel_close, 1);
    assert_eq!(stats.partial_completed, 1);
    assert_eq!(stats.partial_errors, 4);
    assert_eq!(stats.skipped_bits, MAX_SINGLE_PARTIAL_BITS as u64 + 24);
    assert_eq!(stats.unfinished_partials, u64::from(channels));
    assert_eq!(
        stats.unfinished_partial_bits,
        (MAX_BUFFERED_PARTIAL_BITS - MAX_SINGLE_PARTIAL_BITS + 8) as u64
    );
}

#[test]
fn unfinished_evidence_is_ordered_and_not_replayed_by_a_second_finish() {
    let mut input = Assembly::new();
    for channel in [9, 0, u32::MAX, 22] {
        input.send(&fragment(channel, true, false, 16).packet());
    }
    let mut delivered = Vec::new();
    for _ in 0..2 {
        input
            .net
            .finish_with_sink(
                &input.registry,
                &mut |event: BlockEvent<'_>, _: &Registry| {
                    let BlockEvent::RejectedPartial(row) = event else {
                        panic!("unexpected final event")
                    };
                    assert!(row.rejection_packet_id.is_none());
                    assert_eq!(row.payload.bit_len(), 16);
                    delivered.push(row.header.channel_index);
                    Ok::<_, ()>(BlockDecision::Continue)
                },
            )
            .unwrap();
    }
    assert_eq!(delivered, [0, 9, 22, u32::MAX]);
    assert_eq!(input.net.stats().unfinished_partial_bits, 64);
}

#[test]
fn interrupted_assemblies_charge_each_window_once_and_discard_the_chain() {
    use PartialPayloadReason::*;
    for (reason, first, last, reliable) in [
        (MismatchedContinuation, false, true, false),
        (NonByteAlignedFragment, false, false, true),
        (OverlappingInitial, true, true, true),
    ] {
        let mut input = Assembly::new();
        let id = u32::MAX;
        input.send(&fragment(id, true, false, 16).packet());
        input.send(&fragment(id, false, false, 8).packet());
        let mut bad = fragment(id, first, last, 5);
        bad.reliable = reliable;
        input.send(&bad.packet());
        input.send(&fragment(id, false, true, 3).packet());
        input.net.finish();
        assert_eq!(
            input.rejected,
            [(id, reason, 24), (id, reason, 5), (id, MissingInitial, 3)]
        );
        let stats = input.net.stats();
        assert_eq!(stats.skipped_bits, 32);
        assert_eq!((stats.partial_bunches, stats.partial_errors), (4, 2));
        assert_eq!(stats.partial_overlapping_initial, u64::from(first));
        assert_eq!(stats.partial_non_byte_aligned, u64::from(!last));
        assert_eq!(stats.partial_mismatched_continuation, u64::from(!reliable));
        assert_eq!(stats.partial_missing_initial_bits, 3);
        assert_eq!((stats.partial_completed, stats.unfinished_partials), (0, 0));
    }
}

#[test]
fn reused_channel_delivers_closes_and_rejections_to_the_right_generation() {
    #[derive(Debug, PartialEq)]
    enum Step {
        Open(u32, i32),
        Close(u32, bool),
        Reject(PartialPayloadReason, i32, i32, i32),
        Block(u32, i32, i32),
        Field(u32),
    }
    let id = 7;
    let a = Actor::new(Build::V1311, id, 3);
    let b = Actor::new(Build::V1311, id, 5);
    let mut bunches = vec![
        a.open(None, &[]),
        fragment(id, true, false, 16),
        Bunch::close(id, 1),
        a.update([false; 5]),
        b.open(None, &[]),
        b.destroy(),
        fragment(id, false, true, 3),
    ];
    let mut replacement = a.open(None, &a.properties(&[(3, vec![true])]));
    replacement.close = Some(14);
    bunches.extend(replacement.fragments(2));
    let last = bunches.len() as i32 - 1;
    assert!(last > 7);
    bunches.push(a.destroy());

    let mut seen = Vec::new();
    let mut net = ReplicationReader::new(Build::V1311.branch()).unwrap();
    let mut registry = Registry::new();
    for (i, bunch) in bunches.into_iter().enumerate() {
        net.process_packet(
            &bunch.packet(),
            i as i32,
            &mut registry,
            &mut |event: BlockEvent<'_>, _: &Registry| {
                seen.push(match event {
                    BlockEvent::ActorOpen(state) => {
                        Step::Open(state.actor_net_guid.0, state.open_packet_id)
                    }
                    BlockEvent::ActorClose {
                        actor_net_guid,
                        dormant,
                        ..
                    } => Step::Close(actor_net_guid.0, dormant),
                    BlockEvent::ContentBlock { context, .. } => Step::Block(
                        context.actor_net_guid.0,
                        context.initial_packet_id,
                        context.completion_packet_id,
                    ),
                    BlockEvent::Field { handle, payload } => {
                        assert_eq!(payload.bit_len(), 1);
                        assert_eq!(payload.to_vec(), [1]);
                        Step::Field(handle)
                    }
                    BlockEvent::RejectedPartial(row) => {
                        let saved = row.to_record();
                        assert_eq!(saved.channel_index, id);
                        assert_eq!(saved.raw_bits, if i == 5 { vec![255; 2] } else { vec![7] });
                        Step::Reject(
                            row.reason,
                            saved.source_packet_id,
                            saved.rejection_packet_id.unwrap(),
                            saved.channel_sequence,
                        )
                    }
                    _ => panic!("unexpected replication event"),
                });
                Ok::<_, ()>(BlockDecision::Continue)
            },
        )
        .unwrap();
    }
    net.finish();
    assert_eq!(
        seen,
        [
            Step::Open(3, 0),
            Step::Close(3, true),
            Step::Open(5, 4),
            Step::Close(5, false),
            Step::Reject(PartialPayloadReason::ChannelClosed, 1, 5, 2),
            Step::Reject(PartialPayloadReason::MissingInitial, 6, 6, 1),
            Step::Open(3, 7),
            Step::Block(3, 7, last),
            Step::Field(3),
            Step::Close(3, false),
        ]
    );
    let stats = net.stats();
    assert_eq!((stats.actor_opens, stats.actor_closes), (3, 3));
    assert_eq!(
        (
            stats.channel_reopens_while_open,
            stats.failed_reopens_while_open
        ),
        (0, 0)
    );
    assert_eq!(
        (
            stats.bunches_on_unopened_channel,
            stats.unopened_channel_bits
        ),
        (1, 5)
    );
    assert_eq!(
        (stats.partial_channel_close, stats.partial_missing_initial),
        (1, 1)
    );
    assert_eq!((stats.partial_completed, stats.unfinished_partials), (1, 0));
    assert_eq!(stats.skipped_bits, 19);
}
