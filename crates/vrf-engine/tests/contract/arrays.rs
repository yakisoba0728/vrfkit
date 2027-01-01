#![forbid(unsafe_code)]

use super::*;
use vrf_engine::ReplaySummary;
use vrf_records::{FieldRecord, FieldValue};
use vrf_testkit::{
    BitWrite, effects, pack,
    replication::{array, float, guid, layout, life_change},
    schema::export_field_with_checksum,
};

fn rows_and_stats(frames: &[u8]) -> (Vec<FieldRecord>, ReplaySummary) {
    let data = data_replay(frames);
    let mut rows = Vec::new();
    let summary = reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(records) = event {
                rows.extend_from_slice(records.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(summary.field_rows, rows.len() as u64);
    let diagnostic = reader().diagnose(&data, false).unwrap();
    assert_eq!(diagnostic.sink_main, summary.decode);
    (rows, summary)
}

#[test]
fn sparse_references_require_matching_member_declarations_and_distinct_indices() {
    const GROUP: &str = "/Script/ShooterGame.ActorListTransitionContext";
    let actor = Actor::new(BUILD, 3, 5);
    let declared = Snapshot {
        guids: vec![Guid::new(5, 0, GROUP)],
        groups: vec![
            Group::new(1, GROUP, 2)
                .field(0, "Actors", 898_531_397)
                .field(1, "Actors", 4_246_115_841),
        ],
    };
    let refs = array(4, &[(2, vec![(1, guid(700))]), (0, vec![(1, guid(54))])]);
    let duplicate = array(1, &[(0, vec![(1, guid(31))]), (0, vec![(1, guid(54))])]);
    let mut empty = array(0, &[]);
    empty.u8(0);
    let block = actor.properties(&[(0, refs.clone()), (0, duplicate), (0, empty)]);
    let mut frames = Frame::new(1.)
        .schema(&declared)
        .bunch(actor.open(None, &block))
        .encode();
    let mut changed = Frame::new(2.);
    changed
        .commands
        .push(export_field_with_checksum(1, 1, "Actors", 0));
    changed
        .bunch(actor.update(actor.properties(&[(0, refs.clone())])))
        .write_to(&mut frames);
    let (rows, summary) = rows_and_stats(&frames);
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0].field_name.as_deref(), Some("Actors[2].Actors"));
    assert_eq!(rows[1].field_name.as_deref(), Some("Actors[0].Actors"));
    assert_eq!(rows[0].value, FieldValue::I64(700));
    assert_eq!(rows[1].value, FieldValue::I64(54));
    assert!(rows[..2].iter().all(|r| r.compatible_checksum.is_none()));
    assert!(
        rows[2..]
            .iter()
            .all(|r| r.field_name.as_deref() == Some("Actors"))
    );
    for i in [2, 5] {
        assert_eq!(rows[i].raw_bits.as_deref(), Some(pack(&refs).as_slice()));
    }
    let stats = summary.decode;
    assert_eq!(stats.route_children_actor_list_actors, 2);
    assert_eq!(stats.actor_list_actors_empty_trailers, 1);
    assert_eq!(stats.actor_list_actors_declaration_refusals, 1);
    assert_eq!(stats.array.errors, 1);
}

#[test]
fn typed_life_changes_precede_the_parent_and_reject_a_late_schema_conflict() {
    const CLASS: &str = "/Script/ShooterGame.DamageableComponent";
    const CALL: &str = "MulticastSectionLifeChange";
    let actor = Actor::new(BUILD, 3, 5);
    let declared = Snapshot {
        guids: vec![Guid::new(5, 0, CLASS)],
        groups: vec![
            Group::cache(1, CLASS, 4).field(3, CALL, 21),
            Group::new(2, format!("{CLASS}:{CALL}"), 5)
                .field(0, "LifeChangeEvents", 785_272_984)
                .field(1, "ChangedComponent", 1_916_404_200)
                .field(2, "LifeResult", 2_548_634_715)
                .field(3, "DeltaLife", 1_295_195_562)
                .field(4, "bAliveAfterChange", 68_895_389),
        ],
    };
    let mut changes = Vec::new();
    changes.int_packed(1);
    life_change(&mut changes, 0, 0, 73, 12.5, -7.5, true);
    changes.int_packed(0);
    let block = actor.calls(4, &[(3, layout(&[(0, changes)]))]);
    let mut frames = Frame::new(1.)
        .schema(&declared)
        .bunch(actor.open(None, &block))
        .encode();
    let mut changed = Frame::new(2.);
    changed
        .commands
        .push(export_field_with_checksum(2, 2, "LifeResult", 1));
    changed.bunch(actor.update(block)).write_to(&mut frames);
    let (rows, summary) = rows_and_stats(&frames);
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0].value, FieldValue::I64(73));
    assert_eq!(rows[1].value, FieldValue::F64(12.5));
    assert_eq!(rows[2].value, FieldValue::F64(-7.5));
    assert_eq!(rows[3].value, FieldValue::Bool(true));
    assert_eq!(
        rows[0].field_name.as_deref(),
        Some("MulticastSectionLifeChange.LifeChangeEvents[0].ChangedComponent")
    );
    assert!(rows.iter().all(|r| r.handle == 3));
    assert_eq!(rows[4].field_name, rows[5].field_name);
    assert_eq!(rows[4].raw_bits, rows[5].raw_bits);
    assert_eq!(summary.decode.array_leaf_refusals, 1);
    assert_eq!(summary.decode.array_leaf_decode_errors, 1);
}

#[test]
fn effect_memo_checks_bit_length_and_kind_and_never_hides_a_bad_repeat() {
    let actor = Actor::new(BUILD, 3, 5);
    let declared = Snapshot {
        guids: vec![Guid::new(5, 0, MAIN)],
        groups: vec![
            Group::cache(1, MAIN, 2).field(1, "Notify", 7),
            Group::new(2, format!("{MAIN}:Notify"), 3)
                .field(1, "FloatValues", 13)
                .field(2, "ObjectValues", 14),
        ],
    };
    let good = effects::array(&[effects::pair(1, 2, &float(2.5))]);
    let mut short = good.clone();
    short.pop();
    assert_eq!(pack(&short), pack(&good));
    let mut bad = short.clone();
    bad.pop();
    let values = [
        (1, good.clone()),
        (1, good.clone()),
        (1, short.clone()),
        (1, short),
        (2, good.clone()),
        (1, good),
        (1, bad),
    ];
    let mut frames = Vec::new();
    for (i, value) in values.into_iter().enumerate() {
        let mut frame = Frame::new(i as f32);
        let block = actor.calls(2, &[(1, layout(&[value]))]);
        if i == 0 {
            frame.schema(&declared).bunch(actor.open(None, &block));
        } else {
            frame.bunch(actor.update(block));
        }
        frame.write_to(&mut frames);
    }
    let (rows, summary) = rows_and_stats(&frames);
    assert_eq!(rows.len(), 7);
    for i in [0, 1, 5] {
        assert_eq!(rows[i].value_str(), Some("[{\"tag\":2,\"value\":2.5}]"));
    }
    for i in [2, 3, 4, 6] {
        assert_eq!(rows[i].value, FieldValue::None);
        assert!(rows[i].raw_bits.is_some());
    }
    assert_eq!(summary.decode.effect_blobs_decoded, 3);
    assert_eq!(summary.decode_error_count, 4);
    assert_eq!(summary.decode_errors[0].count, 2);
    assert_eq!(summary.decode_errors.len(), 3);
}

#[test]
fn china_1309_round_results_agree_in_expanded_fields_and_gameplay_capture() {
    use vrf_decode::Value;
    use vrf_engine::Routes;
    use vrf_testkit::{Header, Info, unpack};

    const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    // Synthetic actor 5, one round, Red wins by detonation. This is the
    // regional wire encoding of a complete two-team update (714 bits).
    const WIRE: &str = concat!(
        "ba2c26c1fd47c64b23b7859f8ef12badc1324080d110dce180e3f68bd7be",
        "a8e2bb1cf389cd3db852e71069b47624f70e5046f583be47f79b0d8071c9",
        "25839b715cd81e1db0c6059cdb916d0c5c6a4556d1603bcf94a91be47700",
    );
    let bytes: [u8; WIRE.len() / 2] =
        std::array::from_fn(|i| u8::from_str_radix(&WIRE[i * 2..i * 2 + 2], 16).unwrap());
    let mut block = vec![true, true];
    block.sized(&unpack(&bytes)[..714]);
    let schema = Snapshot {
        guids: vec![Guid::new(5, 0, GAME)],
        groups: vec![
            Group::new(1, GAME, 142)
                .field(81, "RoundResults", 1_690_573_007)
                .field(82, "WinningTeamMode", 3_386_225_255)
                .field(83, "WinningTeam", 1_483_079_871)
                .field(84, "WinningTeamRole", 1_956_960_439)
                .field(85, "TeamResults", 2_407_415_955)
                .field(86, "TeamName", 1_611_505_282)
                .field(87, "TeamNumber", 2_649_477_442)
                .field(88, "TeamRole", 2_303_278_884)
                .field(89, "TeamOutcome", 188_413_519)
                .field(91, "RoundResult", 933_158_172),
        ],
    };
    let actor = Actor::new(Build::V1309, 3, 5);
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(None, &block))
        .encode();
    let header = Header {
        branch: "++Ares-Core+release-china-13.09",
        ..Header::for_build(actor.build)
    };
    let mut replay = Replay::from_parts(&Info::default(), &header);
    replay.data(0, 1000, &frame);
    let engine = ReplayReader::new(ReadOptions::default().with_routes(Routes::GAMEPLAY));
    let mut observed = 0;
    engine
        .read(&replay.finish(), &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                let value = |name: &str| {
                    &rows
                        .fields
                        .iter()
                        .find(|row| row.field_name.as_deref() == Some(name))
                        .unwrap()
                        .value
                };
                assert_eq!(
                    value("RoundResults[0].WinningTeamMode"),
                    &FieldValue::I64(2)
                );
                assert_eq!(
                    value("RoundResults[0].TeamResults[1].TeamOutcome"),
                    &FieldValue::I64(2)
                );
                let wire = rows.wire_at(rows.fields.len() - 1).unwrap();
                let Value::RoundResults(updates) = wire.value.as_ref().unwrap() else {
                    panic!("wrong route")
                };
                assert_eq!(updates.len(), 1);
                let result = &updates[0].result;
                assert_eq!(result.winning_team.as_deref(), Some("Red"));
                assert_eq!(result.winning_team_mode, Some(2));
                assert_eq!(result.round_result.unwrap().as_str(), "detonate");
                let teams = result.team_results.as_ref().unwrap();
                assert_eq!(teams.len(), 2);
                assert_eq!(teams[1].team_name.as_deref(), Some("Blue"));
                assert_eq!(teams[1].team_outcome, Some(2));
                observed += 1;
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(observed, 1);
}
