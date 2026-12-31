#![forbid(unsafe_code)]

use super::support::{Rig, Value, actor};
use vrf_base::{Cursor, ReadError};
use vrf_net::{
    BlockDecision, BlockEvent, FieldError, FieldSink, StreamFailureCause as Cause, StreamKind,
    parse_class_net_cache, parse_rep_layout,
};
use vrf_records::{NetGuid, Registry};
use vrf_testkit::actor::{Actor, Target, delete};
use vrf_testkit::replication::{calls, layout, uint};
use vrf_testkit::{BitBuf, BitWrite, Build, pack};

#[test]
fn every_profile_delivers_fields_and_calls_in_physical_order() {
    for &build in Build::ALL {
        let actor = Actor::new(build, 199, 317);
        let mut rig = Rig::new(build);
        rig.trace.functions = 3;
        let body = vec![true; 65];
        let mut bits = actor.properties(&[(301, vec![]), (0, body.clone()), (301, vec![true])]);
        bits.extend(actor.calls(3, &[(2, uint(5, 3)), (0, vec![])]));
        rig.send(actor.open(None, &bits));
        assert_eq!(
            rig.trace.names,
            [
                "open", "block", "field", "field", "field", "block", "rpc", "rpc"
            ]
        );
        assert_eq!(
            rig.trace.fields[0],
            Value {
                handle: 301,
                bits: 0,
                bytes: vec![]
            }
        );
        assert_eq!(rig.trace.fields[1].bytes, pack(&body));
        assert_eq!(rig.trace.fields[2].bytes, [1]);
        assert_eq!(
            rig.trace.calls[0],
            Value {
                handle: 2,
                bits: 3,
                bytes: vec![5]
            }
        );
        let stats = rig.reader.stats();
        assert_eq!(
            (stats.fields, stats.rpcs, stats.lost_content_blocks()),
            (3, 2, 0)
        );
    }
}

#[test]
fn subobjects_preserve_outer_class_zero_delete_flags_and_block_boundaries() {
    let a = actor(13);
    let mut bits = a.block(Target::Actor, true, &[]);
    bits.extend(a.block(Target::Stable(0), false, &[]));
    bits.extend(a.block(
        Target::Subobject {
            id: 24,
            class: 17,
            outer: Some(0),
        },
        true,
        &layout(&[(2, vec![true])]),
    ));
    bits.extend(delete(24, Some(0)));
    bits.extend(delete(25, None));
    bits.extend(delete(26, Some(0x9b)));
    bits.extend(a.block(
        Target::Subobject {
            id: 27,
            class: 29,
            outer: None,
        },
        false,
        &[],
    ));
    let mut rig = Rig::default();
    rig.send(a.open(None, &bits));
    let blocks = &rig.trace.blocks;
    assert_eq!(blocks.len(), 7);
    for (index, (ctx, _, len)) in blocks.iter().enumerate() {
        assert_eq!(ctx.block_index, index as u32);
        assert_eq!(ctx.bunch_index, 0);
        assert_eq!(ctx.actor_net_guid, NetGuid(13));
        assert_eq!(*len != 0, index == 2);
    }
    assert!(blocks[0].1.is_actor);
    assert!(!blocks[1].1.is_actor && blocks[1].1.is_stably_named);
    assert_eq!(blocks[1].1.object_net_guid, NetGuid(0));
    assert!(blocks[2].1.has_class_net_guid);
    assert_eq!(blocks[2].1.class_net_guid, NetGuid(17));
    assert_eq!(blocks[2].1.outer_net_guid, NetGuid(0));
    assert!(blocks[3].1.is_deleted && !blocks[3].1.has_class_net_guid);
    assert!(blocks[4].1.is_deleted && blocks[4].1.has_class_net_guid);
    assert_eq!(blocks[4].1.class_net_guid, NetGuid(0));
    assert_eq!(blocks[5].1.delete_flags, 0x9b);
    assert_eq!(blocks[6].1.outer_net_guid, NetGuid(13));
    let s = rig.reader.stats();
    assert_eq!(
        (
            s.content_blocks,
            s.deleted_blocks,
            s.classified_content_blocks()
        ),
        (7, 3, 4)
    );
    assert_eq!((s.rpc_stream_failures, s.fields), (0, 1));
}

#[test]
fn exact_unaligned_tail_accepts_decoded_preserved_and_rejected_feedback() {
    let a = actor(3);
    let tail = calls(5, &[(4, uint(23, 5)), (0, vec![true])]);
    let mut properties = layout(&[(7, uint(1, 3))]);
    properties.extend_from_slice(&tail);
    let block = a.block(Target::Stable(15), true, &properties);
    for (decision, rpc_count, failure, preserved, cause) in [
        (
            BlockDecision::TailDecoded { rpc_count: 2 },
            2,
            0,
            0,
            Cause::ReadError,
        ),
        (
            BlockDecision::TailPreserved {
                cause: Cause::UnverifiedRepLayoutTail,
            },
            0,
            1,
            1,
            Cause::UnverifiedRepLayoutTail,
        ),
        (
            BlockDecision::TailUnpreserved {
                cause: Cause::ReadError,
            },
            0,
            1,
            0,
            Cause::ReadError,
        ),
        (
            BlockDecision::Continue,
            0,
            1,
            0,
            Cause::UnverifiedRepLayoutTail,
        ),
    ] {
        let mut rig = Rig::default();
        rig.trace.tail = decision;
        rig.send(a.open(None, &block));
        let s = rig.reader.stats();
        assert_eq!((s.fields, s.rpcs), (1, rpc_count));
        assert_eq!(
            rig.trace.tails,
            [Value {
                handle: 3,
                bits: tail.len() as u64,
                bytes: pack(&tail)
            }]
        );
        assert_eq!(s.rpc_stream_failures, failure);
        assert_eq!(s.unresolved_rpc_payloads_preserved, preserved);
        assert_eq!(s.skipped_bits, failure * tail.len() as u64);
        assert_eq!(s.lost_content_blocks(), failure - preserved);
        if failure != 0 {
            assert_eq!(
                rig.trace.names,
                ["open", "block", "field", "tail", "failure"]
            );
            let (item, bytes) = &rig.trace.failures[0];
            assert_eq!(item.cause, cause);
            assert_eq!(
                (item.kind, item.record_offset, item.record_handle),
                (StreamKind::Rpc, None, None)
            );
            assert_eq!(
                (item.consumed_bits, item.remaining_bits),
                (0, tail.len() as u64)
            );
            assert_eq!(item.payload_preserved, preserved == 1);
            assert_eq!(bytes, &pack(&tail));
        } else {
            assert_eq!(rig.trace.names, ["open", "block", "field", "tail"]);
        }
    }
}

#[test]
fn unresolved_rpc_retains_only_the_current_block_and_clears_padding() {
    let a = actor(3);
    let mut rig = Rig::default();
    let mut bits = a.properties(&[(0, vec![true; 512])]);
    let short = uint(13, 5);
    bits.extend(a.block(Target::Actor, false, &short));
    bits.extend(a.properties(&[(1, vec![false])]));
    rig.send(a.open(None, &bits));
    assert_eq!(
        rig.trace.names,
        [
            "open", "block", "field", "block", "failure", "block", "field"
        ]
    );
    let (item, raw) = &rig.trace.failures[0];
    assert_eq!(item.cause, Cause::UnresolvedFunctionCount);
    assert!(item.payload_preserved);
    assert_eq!(raw, &[13]);
    let s = rig.reader.stats();
    assert_eq!(s.rpc_payloads_lost(), Some(0));
    assert_eq!(s.lost_content_blocks(), 0);
    assert_eq!(s.skipped_bits, 5);
}

#[test]
fn field_failure_charges_a_declared_overrun_differently_from_read_failure() {
    let a = actor(3);
    for overrun in [false, true] {
        let mut plain = vec![false];
        plain.field(0, &[true, false]);
        let start = plain.len() as u64;
        plain.int_packed(4);
        if overrun {
            plain.int_packed(128).bit(true);
        } else {
            plain.u8(1);
        }
        let mut bits = a.block(Target::Actor, true, &plain);
        bits.extend(a.properties(&[(1, vec![true])]));
        let mut rig = Rig::default();
        rig.send(a.open(None, &bits));
        assert_eq!(rig.trace.fields.len(), 2);
        let (f, raw) = &rig.trace.failures[0];
        assert_eq!(raw, &pack(&plain));
        assert_eq!(f.record_offset, Some(start));
        assert_eq!(f.record_handle, Some(3));
        assert_eq!(f.kind, StreamKind::RepLayout);
        let total = plain.len() as u64;
        let stats = rig.reader.stats();
        if overrun {
            assert_eq!(f.cause, Cause::AbandonedTail);
            assert_eq!(
                (f.consumed_bits, stats.skipped_bits),
                (start, total - start)
            );
        } else {
            assert_eq!(f.cause, Cause::ReadError);
            assert_eq!((f.remaining_bits, stats.skipped_bits), (0, total));
        }
        assert_eq!(
            (stats.field_stream_failures, stats.lost_content_blocks()),
            (1, 1)
        );
    }
}

#[test]
fn missing_terminator_is_a_failed_handle_without_a_stale_record() {
    let a = actor(3);
    let mut rig = Rig::default();
    let mut plain = vec![false];
    plain.field(123, &[]);
    rig.send(a.open(None, &a.block(Target::Actor, true, &plain)));
    rig.send(a.update(a.block(Target::Actor, true, &[false])));
    assert_eq!(rig.trace.fields.len(), 1);
    for (failure, _) in &rig.trace.failures {
        assert_eq!(failure.cause, Cause::ReadError);
        assert_eq!(failure.record_handle, None);
        assert_eq!(failure.record_offset, Some(u64::from(failure.bit_count)));
    }
    assert_eq!(rig.reader.stats().skipped_bits, (plain.len() + 1) as u64);
}

#[test]
fn rpc_walk_keeps_prefix_and_checks_the_capacity_one_handle() {
    let a = actor(3);
    let good = calls(1, &[(0, vec![true, false])]);
    for (suffix, cause) in [
        (vec![true], Cause::AbandonedTail),
        (vec![true; 9], Cause::AbandonedTail),
        (vec![false], Cause::AbandonedTail),
        ([vec![false], uint(1, 8)].concat(), Cause::ReadError),
        ([vec![false], uint(88, 8)].concat(), Cause::AbandonedTail),
    ] {
        let mut rig = Rig::default();
        rig.trace.functions = 1;
        let bits = [good.clone(), suffix.clone()].concat();
        rig.send(a.open(None, &a.block(Target::Actor, false, &bits)));
        assert_eq!(rig.trace.calls.len(), 1);
        let f = rig.trace.failures[0].0;
        assert_eq!(f.cause, cause);
        assert_eq!(f.record_handle, Some(u32::from(suffix[0])));
        assert_eq!(f.record_offset, Some(good.len() as u64));
        let charged = if cause == Cause::ReadError {
            bits.len()
        } else {
            suffix.len()
        };
        assert_eq!(rig.reader.stats().skipped_bits, charged as u64);
    }
}

#[test]
fn a_non_error_consumer_value_stops_before_any_later_event() {
    let a = actor(9);
    let mut rig = Rig::default();
    let mut names = vec![];
    let packet = a
        .open(None, &a.properties(&[(0, vec![]), (1, vec![])]))
        .packet();
    let mut sink = |event: BlockEvent<'_>, _: &Registry| {
        names.push(());
        if let BlockEvent::Field { handle: 0, .. } = event {
            return Err(42u8);
        }
        Ok(BlockDecision::Continue)
    };
    let err = rig
        .reader
        .process_packet(&packet, 0, &mut rig.registry, &mut sink)
        .unwrap_err();
    assert_eq!(err, ReadError::Consumer(42));
    assert_eq!(names.len(), 3);
}

#[test]
fn every_callback_sees_only_current_block_storage_even_after_a_large_payload() {
    let a = actor(7);
    let mut rig = Rig::default();
    rig.send(a.open(None, &[]));
    let mut combined = layout(&[(1, vec![false; 5])]);
    combined.extend_bits(&[true, false, true]);
    let mut visits = [0; 4];
    for (is_layout, functions, bits) in [
        (true, 0, layout(&[(0, vec![true; 11_000])])),
        (
            false,
            3,
            calls(3, &[(0, vec![true; 3]), (1, vec![false; 17])]),
        ),
        (true, 0, combined),
        (false, 0, vec![true; 9]),
        (true, 0, vec![false]),
    ] {
        let expected = pack(&bits);
        let data = a.update(a.block(Target::Actor, is_layout, &bits)).packet();
        let mut sink = |event: BlockEvent<'_>, _: &Registry| {
            let (slot, span) = match event {
                BlockEvent::ContentBlock { bit_count, .. } => {
                    assert_eq!(bit_count as usize, bits.len());
                    return Ok::<_, ()>(BlockDecision::FunctionCount(functions));
                }
                BlockEvent::Field { payload, .. } => (0, payload),
                BlockEvent::Rpc { payload, .. } => (1, payload),
                BlockEvent::RepLayoutTail { payload, .. } => (2, payload),
                BlockEvent::StreamFailure { payload, .. } => (3, payload),
                _ => panic!("unexpected event"),
            };
            assert_eq!(span.data(), expected.as_slice());
            visits[slot] += 1;
            Ok(BlockDecision::Continue)
        };
        rig.reader
            .process_packet(&data, 1, &mut rig.registry, &mut sink)
            .unwrap();
    }
    assert_eq!(visits, [2, 2, 1, 3]);
}

#[derive(Default)]
struct Counters(u32, u32);

#[test]
fn standalone_readers_respect_nonzero_span_starts_and_prior_cursor_reads() {
    struct Body {
        calls: bool,
        visits: u32,
    }
    impl Body {
        fn check(&mut self, call: bool, handle: u32, size: u32, r: Cursor<'_>) {
            assert_eq!(call, self.calls);
            assert_eq!((handle, size), (2, 5));
            assert_eq!(r.bit_pos(), 0);
            assert_eq!(r.remaining_span().to_vec(), [0x13]);
            self.visits += 1;
        }
    }
    impl FieldSink for Body {
        fn on_field(&mut self, h: u32, n: u32, r: Cursor<'_>) {
            self.check(false, h, n, r)
        }
        fn on_rpc(&mut self, h: u32, n: u32, r: Cursor<'_>) {
            self.check(true, h, n, r)
        }
    }
    let entry = [(2, vec![true, true, false, false, true])];
    for (rpc, body) in [(true, calls(3, &entry)), (false, layout(&entry))] {
        for offset in 0..8 {
            for prefix in 0..9 {
                let mut wire = vec![true; offset + prefix];
                wire.extend_bits(&body).extend_bits(&[true; 16]);
                let data = pack(&wire);
                let mut input =
                    vrf_base::BitSpan::new(&data, offset as u64, (prefix + body.len()) as u64)
                        .unwrap()
                        .cursor();
                input.skip_bits(prefix as u64).unwrap();
                let mut sink = Body {
                    calls: rpc,
                    visits: 0,
                };
                let result = if rpc {
                    parse_class_net_cache(&mut input, 3, &mut sink)
                } else {
                    parse_rep_layout(&mut input, &mut sink)
                };
                assert_eq!(result.unwrap(), (1, 0));
                assert_eq!(sink.visits, 1);
                assert!(input.at_end());
            }
        }
    }
}

impl FieldSink for Counters {
    fn on_field(&mut self, _: u32, len: u32, body: Cursor<'_>) {
        assert_eq!(u64::from(len), body.remaining());
        self.0 += 1;
    }

    fn on_rpc(&mut self, _: u32, len: u32, body: Cursor<'_>) {
        assert_eq!(u64::from(len), body.remaining());
        self.1 += 1;
    }
}

#[test]
fn standalone_walk_consumes_tails_and_returns_bounded_windows() {
    let mut sink = Counters::default();
    let rpc = calls(3, &[(2, vec![true; 77]), (1, vec![])]);
    let mut plain = layout(&[(0, vec![]), (7, vec![true; 135])]);
    plain.extend_from_slice(&rpc);
    let mut storage = pack(&plain);
    let mut input = Cursor::with_bit_len(&storage, plain.len() as u64).unwrap();
    assert_eq!(
        parse_rep_layout(&mut input, &mut sink).unwrap(),
        (2, rpc.len() as u64)
    );
    assert!(input.at_end());

    storage = pack(&rpc);
    let mut input = Cursor::with_bit_len(&storage, rpc.len() as u64).unwrap();
    assert_eq!(
        parse_class_net_cache(&mut input, 0, &mut sink),
        Err(FieldError::UnresolvedFunctionCount)
    );
    assert_eq!(
        parse_class_net_cache(&mut input, 3, &mut sink).unwrap(),
        (2, 0)
    );
    assert!(input.at_end());
    assert_eq!((sink.0, sink.1), (2, 2));

    let mut invalid = BitBuf::new();
    invalid.bit(false).int_packed(1).int_packed(u32::MAX);
    let packed = pack(&invalid);
    let mut input = Cursor::with_bit_len(&packed, invalid.len() as u64).unwrap();
    assert_eq!(
        parse_rep_layout(&mut input, &mut sink).unwrap(),
        (0, (invalid.len() - 1) as u64)
    );
    assert!(input.at_end());
}
