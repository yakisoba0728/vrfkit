#![forbid(unsafe_code)]

//! Consumer-facing boundaries shared by the viewer, bindings and CLI.
use super::support::*;
use std::convert::Infallible;
use vrf_engine::{
    ByteLimit, ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords, Routes,
};
use vrf_game::{
    BodyClaim, EventStream, GameplayEvent, MatchBuilder, MatchError, RosterBuilder, RosterError,
    abilities, blinds, economy, firing, lives, scores, ultimates,
};
use vrf_testkit::{Build, movement::viewer_replay};

#[test]
fn viewer_fanout_keeps_late_roster_evidence_and_default_json() {
    let bytes = viewer_replay(Build::V1311);
    let direct = vrf_game::read(&bytes).unwrap();
    let mut game = MatchBuilder::default();
    let mut credits = economy::Builder::without_roster();
    let mut combat = scores::Builder::default();
    let mut ultimate = ultimates::Builder::default();
    let mut abilities = abilities::Builder::default();
    let mut blinds = blinds::Builder::default();
    let mut shots = firing::Builder::recording_refusals();
    let mut life = lives::Builder::default();
    let options = ReadOptions::default().with_routes(Routes::VIEW.union(Routes::GAMEPLAY));
    let mut characters = Vec::new();
    let replay = ReplayReader::new(options)
        .read(&bytes, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = &event {
                characters.extend(rows.movement.iter().map(|m| m.character_net_guid));
            }
            game.observe(&event).unwrap();
            credits.observe(&event).unwrap();
            combat.observe(&event).unwrap();
            ultimate.observe(&event).unwrap();
            abilities.observe(&event).unwrap();
            blinds.observe(&event).unwrap();
            shots.observe(&event).unwrap();
            life.observe(&event).unwrap();
            Ok::<_, Infallible>(())
        })
        .unwrap();
    let match_data = game.finish(&replay).unwrap();
    let economy = credits
        .finish_with_roster(&replay, &match_data.roster)
        .unwrap();
    assert_eq!(economy.roster, match_data.roster);
    let _ = combat.finish(&replay, scores::Origin::FirstWrite).unwrap();
    let _ = ultimate
        .finish(&replay, ultimates::Origin::FirstWrite)
        .unwrap();
    assert!(abilities.finish(&replay).unwrap().casts().is_empty());
    assert!(blinds.finish(&replay).unwrap().lifetimes().is_empty());
    assert!(shots.finish(&replay).unwrap().shots().is_empty());
    assert!(life.finish(&replay).unwrap().calls().is_empty());
    assert_eq!(characters, [54, 54]);
    assert!(
        matches!(match_data.roster.body(characters[0]), BodyClaim::LastNonzero(p) if p.player_state_net_guid == 12)
    );
    assert_eq!(match_data, direct.value);
    let json = direct.value.to_json(&direct.summary).unwrap();
    let mut wire = vec![];
    match_data.write_json(&replay, &mut wire).unwrap();
    assert_eq!(wire, json.as_bytes());
    assert!(
        !json.contains(
            match_data
                .roster
                .state(12)
                .unwrap()
                .subject
                .as_ref()
                .unwrap()
                .as_str()
        )
    );
}

#[test]
fn a_shared_roster_is_explicit_and_cannot_be_skipped_or_applied_twice() {
    let bytes = viewer_replay(Build::V1311);
    let mut roster = RosterBuilder::default();
    let mut joint = MatchBuilder::without_roster();
    let mut unpaired = MatchBuilder::without_roster();
    let mut own = MatchBuilder::default();
    let summary = ReplayReader::new(joint.requirements())
        .read(&bytes, &mut |event: ReplayEvent<'_>| {
            roster.observe(&event).unwrap();
            joint.observe(&event).unwrap();
            unpaired.observe(&event).unwrap();
            own.observe(&event).unwrap();
            Ok::<_, Infallible>(())
        })
        .unwrap();
    let roster = roster.finish().unwrap();
    assert_eq!(unpaired.finish(&summary), Err(MatchError::Incomplete));
    assert_eq!(
        own.finish_with_roster(&summary, &roster),
        Err(MatchError::Incomplete)
    );
    assert_eq!(
        joint.finish_with_roster(&summary, &roster).unwrap(),
        vrf_game::read(&bytes).unwrap().value
    );
}

#[test]
fn packet_wide_roster_errors_win_over_a_malformed_earlier_write_and_remain_sticky() {
    let mut b = MatchBuilder::default();
    let mut r = summary(Routes::NONE);
    b.observe(&ReplayEvent::Metadata(&r.metadata)).unwrap();
    let fields = [
        field(2, "/wrong", 0, "RoundResults", 0),
        field(2, "/unrelated", 0, &"A".repeat(512), 0),
        subject(2, 'b'),
        subject(2, 'c'),
    ];
    let expected = MatchError::Roster(RosterError::Conflict);
    assert_eq!(
        b.observe(&ReplayEvent::Records(ReplayRecords {
            fields: &fields,
            ..Default::default()
        })),
        Err(expected)
    );
    assert_eq!(
        b.observe(&ReplayEvent::Metadata(&r.metadata)),
        Err(expected)
    );
    r.non_finite_frame_times = 1;
    assert_eq!(b.finish(&r), Err(expected));
}

#[test]
fn bounded_stream_uses_one_visitor_and_no_callbacks_before_the_input_limit_check() {
    let data = viewer_replay(Build::V1311);
    for size in [data.len() - 1, data.len()] {
        let mut seen = Vec::new();
        let mut sink = |ev: GameplayEvent| {
            seen.push(ev.ordinal);
            Ok::<_, Infallible>(())
        };
        let mut adapter = EventStream::new(&mut sink);
        let result = ReplayReader::new(adapter.requirements()).read_bounded(
            &data[..],
            ByteLimit(size),
            &mut adapter,
        );
        let counts = adapter.complete(result);
        if size < data.len() {
            assert!(matches!(counts, Err(ReadError::InputLimit { limit }) if limit.get() == size));
            assert!(seen.is_empty());
        } else {
            assert_eq!(counts.unwrap().round_started, 1);
            assert_eq!(seen, [0]);
        }
    }
}

#[test]
fn a_partial_projection_cannot_publish_or_leave_output_bytes() {
    let bytes = viewer_replay(Build::V1311);
    let decoded = ReplayReader::new(ReadOptions::default().with_routes(Routes::VIEW))
        .project(&bytes, MatchBuilder::default())
        .unwrap();
    assert!(decoded.value.rewards.is_none());
    assert_eq!(
        decoded.value.to_json(&decoded.summary),
        Err(MatchError::Incomplete)
    );
    let mut output = Vec::new();
    let err = decoded
        .value
        .write_json(&decoded.summary, &mut output)
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(output.is_empty());
}

#[test]
fn all_main_sinks_preserve_the_first_refusal_ahead_of_a_bad_clock() {
    use vrf_engine::{RecordSink, ReplaySummary};
    use vrf_game::{
        InputTimeline, InputTimelineError, connections, effects, health, review, targets, weapons,
    };

    // Exercise the trait methods used by ReplayReader::project, including
    // builders whose direct finish method has a different signature.
    #[track_caller]
    fn clock<B>(r: &ReplaySummary, expected: B::Error)
    where
        B: Default + RecordSink,
        B::Error: std::fmt::Debug + PartialEq,
    {
        let mut valid = B::default();
        valid.visit(ReplayEvent::Metadata(&r.metadata)).unwrap();
        assert_eq!(valid.finish(r).err(), Some(expected));

        let mut early = B::default();
        let first = early
            .visit(ReplayEvent::Records(ReplayRecords::default()))
            .unwrap_err();
        assert_eq!(
            early.visit(ReplayEvent::Metadata(&r.metadata)).unwrap_err(),
            first
        );
        assert_eq!(early.finish(r).err(), Some(first));
    }

    let mut replay = summary(Routes::ALL);
    replay.non_finite_frame_times = 1;
    clock::<MatchBuilder>(&replay, MatchError::Clock);
    clock::<InputTimeline>(&replay, InputTimelineError::Clock);
    clock::<abilities::Builder>(&replay, abilities::Error::Clock);
    clock::<abilities::contexts::Builder>(&replay, abilities::Error::Clock.into());
    clock::<blinds::Builder>(&replay, blinds::Error::Clock);
    clock::<connections::Builder>(&replay, connections::Error::Clock);
    clock::<economy::Builder>(&replay, economy::Error::Clock);
    clock::<effects::Builder>(&replay, effects::Error::Clock);
    clock::<firing::Builder>(&replay, firing::Error::Clock);
    clock::<health::Builder>(&replay, health::Error::Clock);
    clock::<lives::Builder>(&replay, lives::Error::Clock);
    clock::<review::Builder>(&replay, review::Error::Clock);
    clock::<scores::Builder>(&replay, scores::Error::Clock);
    clock::<scores::snapshots::Builder>(&replay, scores::snapshots::Error::Clock);
    clock::<targets::Builder>(&replay, targets::Error::Clock);
    clock::<ultimates::Builder>(&replay, ultimates::Error::Clock);
    clock::<weapons::Builder>(&replay, weapons::Error::Clock);
}

#[test]
fn checkpoint_clocks_are_checked_independently_and_cannot_initialize_main_builders() {
    use vrf_engine::{CheckpointEvent, ReplayVisitor};
    use vrf_game::{arenas, health, targets, weapons};
    let (r, mut end) = checkpoint_frame(Routes::NONE, 0.5);
    let mut unknown = summary(Routes::NONE).metadata;
    unknown.header.replay_version.branch = "unmeasured".into();
    {
        let checkpoint = || ReplayEvent::Checkpoint(CheckpointEvent::Summary(&end));
        let metadata = || ReplayEvent::Metadata(&r.metadata);
        let invalid = || ReplayEvent::Metadata(&unknown);
        macro_rules! main {
            ($module:ident) => {{
                use $module::{Builder, Error};
                assert_eq!(
                    Builder::default().visit(checkpoint()),
                    Err(Error::Incomplete)
                );
                let mut unmeasured = Builder::default();
                assert_eq!(unmeasured.visit(invalid()), Err(Error::Unsupported));
                assert_eq!(unmeasured.visit(metadata()), Err(Error::Unsupported));
                let mut attached = Builder::default();
                attached.visit(metadata()).unwrap();
                attached.visit(checkpoint()).unwrap();
                assert_eq!(attached.visit(invalid()), Err(Error::Incomplete));
            }};
        }
        main!(blinds);
        main!(firing);
        main!(health);
        main!(lives);
        main!(scores);
        main!(ultimates);
        main!(weapons);
    }
    end.non_finite_frame_times = 1;
    let branch = &r.metadata.header.replay_version.branch;
    assert_eq!(
        arenas::Builder::default()
            .finish_checkpoint(branch, &end)
            .err(),
        Some(arenas::Error::Clock)
    );
    assert_eq!(
        blinds::SnapshotBuilder::new(branch, 0)
            .unwrap()
            .finish(&end)
            .err(),
        Some(blinds::Error::Clock)
    );
    assert_eq!(
        abilities::SnapshotBuilder::new(branch, 0)
            .unwrap()
            .finish(&end)
            .err(),
        Some(abilities::Error::Clock)
    );
    let mut target = targets::Builder::new(true);
    target.visit(ReplayEvent::Metadata(&r.metadata)).unwrap();
    assert_eq!(
        target.visit(ReplayEvent::Checkpoint(CheckpointEvent::Summary(&end))),
        Err(targets::Error::Clock)
    );
    assert_eq!(target.finish(&r).err(), Some(targets::Error::Clock));
    assert_eq!(r.non_finite_frame_times, 0);
}

#[test]
fn empty_reward_capture_is_distinct_from_missing_capture_even_without_actors() {
    let mut r = summary(Routes::GAMEPLAY);
    let mut good = MatchBuilder::default();
    good.observe(&ReplayEvent::Metadata(&r.metadata)).unwrap();
    let fields = [
        field(2, "/unrelated", 0, "", 0),
        field(2, "/unrelated", 0, "subject", 0),
        field(2, "/unrelated", 0, "Subjecx", 0),
        field(2, "/unrelated", 0, &"S".repeat(64), 0),
    ];
    good.observe(&ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        wire_routes: Routes::GAMEPLAY,
        wire_values: Some(&[]),
        ..Default::default()
    }))
    .unwrap();
    count(&mut r, &fields, &[], &[]);
    assert_eq!(good.finish(&r).unwrap().rewards.unwrap().windows, 0);

    let conflict = [subject(2, 'a'), subject(2, 'b')];
    for (fields, error) in [
        (&[][..], MatchError::Incomplete),
        (&conflict[..], MatchError::Roster(RosterError::Conflict)),
    ] {
        let mut missing = MatchBuilder::default();
        missing
            .observe(&ReplayEvent::Metadata(&r.metadata))
            .unwrap();
        assert_eq!(
            missing.observe(&ReplayEvent::Records(ReplayRecords {
                fields,
                wire_routes: Routes::GAMEPLAY,
                wire_values: None,
                ..Default::default()
            })),
            Err(error)
        );
        assert_eq!(missing.finish(&r), Err(error));
    }
}
