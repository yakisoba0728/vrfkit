#![forbid(unsafe_code)]

//! Exercise the reader's RPC dispatch and final counters as well as the
//! standalone decoder. Keep each outer bunch valid even for a one-bit RPC.

use vrf_base::BitSpan;
use vrf_decode::{RpcDecodeReport, movement};
use vrf_engine::{MovementMode, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::Actor,
    frame::Frame,
    movement::{Move, SLOTS, Update, Variant, Vector, opening, rpc, schema},
    pack,
    packet::Bunch,
    replication::{array, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const MODES: [MovementMode; 3] = [
    MovementMode::Counts,
    MovementMode::Rows,
    MovementMode::RowsWithWire,
];

fn file(build: Build, args: &[BitBuf], stored: bool) -> Vec<u8> {
    let actor = Actor::new(build, 2, 4);
    let mut frame = Frame::new(1.);
    frame
        .schema(&schema(7, 3))
        .bunch(opening(actor, 3, args[0].clone()));
    for payload in &args[1..] {
        frame.bunch(actor.update(actor.calls(SLOTS, &[(0, payload.clone())])));
    }
    // A malformed typed argument and an unfinished partial make the two
    // counters exposed by validation consumers nonzero independently of RPCs.
    let other = Actor::new(build, 6, 5);
    let class = "/Script/Test.Main";
    frame.schema(&Snapshot {
        guids: vec![Guid::new(5, 0, class)],
        groups: vec![
            Group::cache(9, class, 2).field(1, "Notify", 7),
            Group::new(10, format!("{class}:Notify"), 2).field(1, "FloatValues", 13),
        ],
    });
    let invalid = other.calls(2, &[(1, layout(&[(1, vec![true])]))]);
    frame.bunch(other.open(None, &invalid));
    let mut pending = Bunch::new(7, [false; 8]);
    pending.open = true;
    pending.partial = Some((true, false));
    frame.packet(pending.packet());
    let mut replay = if stored {
        Replay::stored(build)
    } else {
        Replay::new(build)
    };
    replay.data(0, 1000, &frame.encode());
    replay.finish()
}

fn decode(bits: &[bool], mode: MovementMode) -> RpcDecodeReport {
    let bytes = pack(bits);
    let mut moves = 0;
    let span = BitSpan::with_bit_len(&bytes, bits.len() as u64).unwrap();
    let result = movement::decode(span, mode, |_, _, wire| {
        assert_ne!(mode, MovementMode::Counts);
        assert_eq!(wire.is_some(), mode == MovementMode::RowsWithWire);
        moves += 1;
    });
    if mode != MovementMode::Counts {
        assert_eq!(moves, result.counts.total_moves);
    }
    result
}

fn check_totals(summary: &ReplaySummary, calls: &[RpcDecodeReport]) {
    let stats = &summary.decode;
    let sum = |value: fn(&vrf_decode::RpcDecodeResult) -> u64| {
        calls.iter().map(|call| value(&call.counts)).sum::<u64>()
    };
    assert_eq!(summary.decode_error_count, 1);
    assert_eq!(summary.partial_rows, 1);
    assert_eq!(summary.movement_rows, sum(|r| r.total_moves.into()));
    assert_eq!(stats.rpcs_emitted, calls.len() as u64 + 1);
    assert_eq!(
        stats.movement_rpc_errors,
        sum(|r| r.error_count.into()) + calls.iter().filter(|r| r.failure.is_some()).count() as u64
    );
    // The remaining published counters use the decoder's own field names.
    // Check their values and their presence even when a total is zero.
    macro_rules! counters {
        ($($name:ident),+ $(,)?) => {
            $(
                let key = concat!("movement_", stringify!($name));
                let expected = sum(|r| u64::from(r.$name));
                assert_eq!(summary.decode_counters[key], expected, "{key}");
            )+
        };
    }
    counters!(
        skipped_properties,
        skipped_property_bits,
        fast_forward_flags,
        component_streams,
        component_complete,
        component_errors,
        component_empty,
        component_envelopes,
        component_payload_bytes,
        component_unused_bits,
        component_input_headers,
        component_discrepancy_headers,
    );
}

fn compare(build: Build, args: &[BitBuf], stored: bool) {
    let bytes = file(build, args, stored);
    let expected: Vec<_> = args
        .iter()
        .map(|a| decode(a, MovementMode::Counts))
        .collect();
    let mut first: Option<ReplaySummary> = None;
    for mode in MODES {
        let mut calls = 0;
        let mut partials = 0;
        let summary = ReplayReader::new(ReadOptions::default().with_movement(mode))
            .read(&bytes, &mut |event: ReplayEvent<'_>| {
                let ReplayEvent::Records(rows) = event else {
                    return Ok(());
                };
                partials += rows.partials.len();
                let [field] = rows.fields else {
                    assert_eq!(rows.movement_count, 0);
                    return Ok(());
                };
                if field.field_name.as_deref() == Some(movement::RPC) {
                    let bits = &args[calls];
                    let report = &expected[calls];
                    assert_eq!(&decode(bits, mode), report, "{mode:?} call {calls}");
                    assert_eq!(field.bit_count as usize, bits.len());
                    assert_eq!(
                        field.raw_bits.as_deref(),
                        report.requires_raw().then(|| pack(bits)).as_deref()
                    );
                    assert_eq!(rows.movement_count, u64::from(report.counts.total_moves));
                    let rendered = if mode == MovementMode::Counts {
                        0
                    } else {
                        rows.movement_count as usize
                    };
                    assert_eq!(rows.movement.len(), rendered);
                    assert_eq!(rows.movement_provenance.len(), rendered);
                    assert_eq!(
                        rows.movement_wire.map(<[_]>::len),
                        (mode == MovementMode::RowsWithWire).then_some(rendered)
                    );
                    calls += 1;
                }
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!((calls, partials), (args.len(), 1));
        check_totals(&summary, &expected);
        if let Some(reference) = &first {
            assert_eq!(summary.decode, reference.decode);
            assert_eq!(summary.decode_counters, reference.decode_counters);
            assert_eq!(summary.network.counters(), reference.network.counters());
            assert_eq!(summary.first_movement_error, reference.first_movement_error);
            assert_eq!(summary.block_verdict(), reference.block_verdict());
        } else {
            first = Some(summary);
        }
    }
}

#[test]
fn every_rpc_prefix_preserves_engine_counts_and_raw_markers() {
    let mut sample = Move::new(128, [-0., 2., -4.], 500);
    sample.optional = Some(7);
    sample.variant = Variant::Angles {
        external: false,
        word: u32::MAX,
    };
    sample.position = Vector::Packed {
        components: [-123, 1, 456],
        scaled: true,
    };
    let first = Update::new(8, [sample]);
    let second = Update::new(10, [Move::new(129, [2., 4., 6.], 0)]);
    let mut batch = rpc(128, &[(127, first)], Some(false));
    batch.truncate(batch.len() - 8);
    batch
        .field(5, &[true; 9])
        .extend_bits(&rpc(1, &[(0, second)], None)[1..]);
    assert_eq!(decode(&batch, MovementMode::Counts).counts.total_moves, 2);
    // Several small replays keep startup costs down and exercise aggregate
    // counters. Each cut is an independent, correctly framed invocation.
    let prefixes: Vec<_> = (0..=batch.len()).map(|n| batch[..n].to_vec()).collect();
    for (i, group) in prefixes.chunks(64).enumerate() {
        compare(Build::V1311, group, i % 2 == 0);
    }
}

#[test]
fn component_failures_and_empty_updates_match_on_both_header_families() {
    let mut good = Move::new(11, [1., 2., 3.], 45);
    good.position = Vector::Double([4.25, -0., -2.]);
    let bad = Move::new(12, [0., f32::NAN, 1.], 90);
    let mut unresolved = Update::new(12, [good]);
    unresolved.input.push(true);
    let args = [
        rpc(1, &[(0, Update::new(10, [good, bad]))], None),
        rpc(1, &[(0, unresolved)], Some(true)),
        layout(&[(
            1,
            array(1, &[(0, vec![(2, uint(8, 32)), (3, vec![false; 40])])]),
        )]),
        rpc(257, &[], None),
        rpc(1, &[(0, Update::new(14, [good]))], None),
    ];
    let partial = decode(&args[0], MovementMode::Counts).counts;
    assert_eq!((partial.total_moves, partial.component_errors), (1, 1));
    assert_eq!(
        decode(&args[2], MovementMode::Counts)
            .counts
            .component_empty,
        1
    );
    for build in [Build::V1106, Build::V1210, Build::VChina1311] {
        compare(build, &args, true);
    }
}
