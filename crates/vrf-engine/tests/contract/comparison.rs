#![forbid(unsafe_code)]

use super::*;
use vrf_engine::{
    ActorListComparator, ActorListComparison, CheckpointComparator, CheckpointEvent,
    ComparisonError, ReadError, ReplayRecords,
};
use vrf_testkit::{
    actor::{Spawn, Target},
    replication::{array, guid, layout},
};

#[test]
fn ties_use_the_last_main_write_even_when_it_follows_the_snapshot() {
    let schema = declarations(MAIN, "Value");
    let actor = Actor::new(BUILD, 3, 5);
    let short = actor.properties(&[(1, vec![true])]);
    let long = actor.properties(&[(1, vec![false, true])]);
    let early = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(None, &short))
        .encode();
    let saved = |time, bits: &[bool]| {
        schema.encode(&Frame::new(time).bunch(actor.open(None, bits)).encode())
    };
    let mut replay = Replay::stored(BUILD);
    replay
        .data(0, 1000, &early)
        .checkpoint(4, 1000, &saved(2., &[short.clone(), long.clone()].concat()))
        .checkpoint(4, 1000, &saved(0.5, &short))
        .checkpoint(4, 1000, &super::saved());
    let mut later = Frame::new(2.).bunch(actor.update(short.clone())).encode();
    Frame::new(2.)
        .bunch(actor.update(long))
        .write_to(&mut later);
    Frame::new(1.5)
        .bunch(actor.update(short))
        .write_to(&mut later);
    replay.data(1000, 2000, &later);

    let result = ReplayReader::new(CheckpointComparator::requirements())
        .project(&replay.finish(), CheckpointComparator::default())
        .unwrap();
    let [ties, early, absent] = result.value.as_slice() else {
        panic!()
    };
    assert_eq!(
        (ties.checked, ties.equal, ties.unequal, ties.width_changes),
        (2, 1, 1, 1)
    );
    assert_eq!((ties.gained, ties.lost, ties.header_equal), (1, 1, 1));
    assert_eq!((ties.same_time, ties.same_time_unequal), (2, 1));
    assert_eq!((early.no_prior, early.header_equal, early.lost), (1, 1, 1));
    assert!(absent.checked > 0);
    assert_eq!(absent.checked, absent.no_stream);
}

#[test]
fn incomplete_skipped_or_repeated_callbacks_cannot_produce_comparisons() {
    use ComparisonError::Incomplete;
    let bytes = timeline();
    for drop_rows in [false, true] {
        let mut consumer = CheckpointComparator::default();
        let result = reader().read(&bytes, &mut |event: ReplayEvent<'_>| match event {
            ReplayEvent::Checkpoint(CheckpointEvent::Records { .. }) if drop_rows => Ok(()),
            ReplayEvent::Checkpoint(CheckpointEvent::Summary(_)) if !drop_rows => Ok(()),
            _ => consumer.observe(&event),
        });
        assert!(matches!(result, Err(ReadError::Consumer(Incomplete))));
        assert_eq!(
            consumer.observe(&ReplayEvent::Records(ReplayRecords::default())),
            Err(Incomplete)
        );
    }
    assert!(matches!(
        ReplayReader::default().project(&bytes, CheckpointComparator::default()),
        Err(ReadError::Consumer(Incomplete))
    ));
    let mut consumer = CheckpointComparator::default();
    let summary = reader().read(&bytes, &mut consumer).unwrap();
    assert_eq!(
        consumer.observe(&ReplayEvent::Metadata(&summary.metadata)),
        Err(Incomplete)
    );
    assert_eq!(consumer.finish(&summary), Err(Incomplete));
}

#[test]
fn a_malformed_short_window_poisons_the_entire_comparison() {
    let mut consumer = CheckpointComparator::default();
    let summary = reader()
        .read(&data_replay(&first_frame()), &mut |event: ReplayEvent<
            '_,
        >| {
            if let ReplayEvent::Records(batch) = event {
                let mut fields = batch.fields.to_vec();
                fields[0].raw_bits.as_mut().unwrap()[0] |= 0x80;
                let bad = ReplayRecords {
                    fields: &fields,
                    ..batch
                };
                assert_eq!(
                    consumer.observe(&ReplayEvent::Records(bad)),
                    Err(ComparisonError::InvalidWindow)
                );
                assert_eq!(
                    consumer.observe(&event),
                    Err(ComparisonError::InvalidWindow)
                );
                Ok(())
            } else {
                consumer.observe(&event)
            }
        })
        .unwrap();
    assert_eq!(
        consumer.finish(&summary),
        Err(ComparisonError::InvalidWindow)
    );
}

#[test]
fn the_short_property_limit_excludes_derived_values_and_rpc_envelopes() {
    let actor = Actor::new(BUILD, 3, 5);
    let mut replay = Replay::stored(BUILD);
    let blocks = actor.properties(&[(1, vec![true; 64]), (1, vec![false; 65])]);
    let frame = Frame::new(1.).bunch(actor.open(None, &blocks)).encode();
    for (path, name) in [
        (MAIN, "Value"),
        (MAIN, "Parent.Child"),
        (MAIN, "Array[1]"),
        ("Owner:Call", "Parameter"),
        ("Owner_ClassNetCache", "Method"),
    ] {
        replay.checkpoint(0, 1000, &declarations(path, name).encode(&frame));
    }
    let result = reader()
        .project(&replay.finish(), CheckpointComparator::default())
        .unwrap();
    assert_eq!(result.summary.checkpoints.field_rows, 10);
    let eligible: Vec<_> = result.value.iter().map(|counts| counts.checked).collect();
    assert_eq!(eligible, [1, 0, 0, 0, 0]);
}

#[test]
fn nonfinite_packetless_frames_reject_both_cutoffs() {
    let frame = Frame::new(f32::NAN).encode();
    let mut replay = Replay::stored(BUILD);
    replay.checkpoint(0, 1000, &Snapshot::default().encode(&frame));
    for bytes in [data_replay(&frame), replay.finish()] {
        assert!(matches!(
            reader().project(&bytes, CheckpointComparator::default()),
            Err(ReadError::Consumer(ComparisonError::NonFiniteTime))
        ));
    }
}

fn lists() -> Vec<u8> {
    const PATH: &str = "/Script/ShooterGame.ActorListTransitionContext";
    let schema = Snapshot {
        guids: vec![Guid::new(5, 0, MAIN), Guid::new(7, 0, PATH)],
        groups: vec![
            Group::new(1, PATH, 3)
                .field(1, "Actors", 898_531_397)
                .field(2, "Actors", 4_246_115_841),
        ],
    };
    let item = Actor::new(BUILD, 3, 66);
    let actor = Actor::new(BUILD, 4, 220);
    let live = Actor::new(BUILD, 5, 224);
    let spawn = Some(Spawn {
        archetype: 5,
        ..Spawn::default()
    });
    let block = |values: &[(u32, u32)]| {
        let writes: Vec<_> = values
            .iter()
            .map(|&(index, id)| (index, vec![(2, guid(id))]))
            .collect();
        item.block(
            Target::Subobject {
                id: 68,
                class: 7,
                outer: None,
            },
            true,
            &layout(&[(1, array(2, &writes))]),
        )
    };
    let mut frames = Frame::new(1.)
        .schema(&schema)
        .bunch(item.open(spawn, &block(&[(1, 224)])))
        .bunch(actor.open(spawn, &[]))
        .encode();
    Frame::new(2.)
        .bunch(item.update(block(&[(0, 222)])))
        .write_to(&mut frames);
    Frame::new(2.)
        .bunch(item.update(block(&[(0, 220)])))
        .bunch(actor.destroy())
        .write_to(&mut frames);
    let saved = |time, first| {
        schema.encode(
            &Frame::new(time)
                .bunch(item.open(spawn, &block(&[(0, first), (1, 224)])))
                .bunch(live.open(spawn, &[]))
                .encode(),
        )
    };
    let mut replay = Replay::stored(BUILD);
    replay
        .checkpoint(0, 1000, &saved(1., 0))
        .checkpoint(1, 1000, &saved(2., 0))
        .checkpoint(2, 2000, &saved(2., 220))
        .data(0, 2000, &frames);
    replay.finish()
}

#[test]
fn sparse_baselines_tied_updates_and_inclusive_closes_preserve_slots() {
    let bytes = lists();
    let result = ReplayReader::new(ActorListComparator::requirements())
        .project(&bytes, ActorListComparator::default())
        .unwrap();
    let history = result.value;
    assert!(history.contexts().eq([(66, 68)]));
    assert!(history.updates(66, 70).is_empty());
    assert_eq!(history.updates(66, 68).len(), 3);
    assert!(history.at(66, 68, 999).is_none());
    assert_eq!(history.at(66, 68, 1000).unwrap().slots, [None, Some(224)]);
    assert_eq!(
        history.at(66, 68, 2000).unwrap().slots,
        [Some(220), Some(224)]
    );
    assert_eq!(
        history.predict_at(66, 68, 2000).unwrap(),
        [Some(0), Some(224)]
    );
    let [missing, cleared, exact] = history.comparisons() else {
        panic!()
    };
    assert_eq!(
        (missing.checked, missing.unknown, missing.cleared),
        (1, 1, 0)
    );
    assert_eq!(
        (cleared.gained, cleared.cleared, cleared.closed_at_frame),
        (1, 1, 1)
    );
    assert_eq!((cleared.projected_equal, cleared.membership_equal), (1, 1));
    assert_eq!(
        (exact.frame_equal, exact.header_equal, exact.lost),
        (1, 1, 1)
    );
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    {
        let dir = vrf_testkit::TestDir::temp();
        let path = dir.join("synthetic.vrf");
        std::fs::write(&path, bytes).unwrap();
        let (native, summary) = vrf_engine::ActorListHistory::read_path(path).unwrap();
        assert_eq!(native.comparisons(), history.comparisons());
        assert_eq!(native.updates(66, 68), history.updates(66, 68));
        assert_eq!(summary.field_rows, result.summary.field_rows);
    }
}

#[test]
fn route_coverage_is_required_even_for_empty_snapshots() {
    let mut replay = Replay::stored(BUILD);
    replay.checkpoint(0, 0, &Snapshot::default().encode(&[]));
    let bytes = replay.finish();
    assert!(matches!(
        reader().project(&bytes, ActorListComparator::default()),
        Err(ReadError::Consumer(ComparisonError::Incomplete))
    ));
    let enabled = ReplayReader::new(ActorListComparator::requirements());
    let mut sink = ActorListComparator::default();
    let mut summary = enabled.read(&bytes, &mut sink).unwrap();
    summary.wire_counts = None;
    assert!(matches!(
        sink.finish(&summary),
        Err(ComparisonError::Incomplete)
    ));
    let decoded = enabled
        .project(&bytes, ActorListComparator::default())
        .unwrap();
    assert_eq!(
        decoded.value.comparisons(),
        &[ActorListComparison::default()]
    );
}

#[test]
fn incomplete_list_capture_and_backwards_deltas_are_distinct_failures() {
    let reader = ReplayReader::new(ActorListComparator::requirements());
    for (drop_values, expected) in [
        (true, ComparisonError::Incomplete),
        (false, ComparisonError::ActorList),
    ] {
        let mut sink = ActorListComparator::default();
        let result = reader.read(&lists(), &mut |event: ReplayEvent<'_>| {
            let ReplayEvent::Records(batch) = event else {
                return sink.observe(&event);
            };
            let mut fields = batch.fields.to_vec();
            for row in &mut fields {
                row.time_ms = 3000 - row.time_ms;
            }
            sink.observe(&ReplayEvent::Records(ReplayRecords {
                fields: &fields,
                wire_values: if drop_values {
                    Some(&[])
                } else {
                    batch.wire_values
                },
                ..batch
            }))
        });
        match result {
            Ok(summary) => {
                assert!(matches!(sink.finish(&summary), Err(error) if error == expected))
            }
            Err(ReadError::Consumer(error)) => assert_eq!(error, expected),
            Err(error) => panic!("{error}"),
        }
    }
}
