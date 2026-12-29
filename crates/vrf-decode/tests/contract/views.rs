#![forbid(unsafe_code)]

use super::support::{RELEASE, registry, row};
use vrf_decode::{
    Scope::{Checkpoint, Main},
    aliases,
    reflection::{self, Decoder, Error, analytics::*},
};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, calls, guid, layout, members, uint},
    schema::{Group, Guid, Snapshot},
};

const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";

fn decoder() -> Decoder {
    Decoder::for_branch(RELEASE).unwrap()
}

#[test]
fn corroborate_winner_without_losing_contradictory_counts() {
    let tables = registry(Snapshot {
        groups: vec![Group::new(1, BOMB, 142).field(52, "CompletionState", 1086860633)],
        ..Snapshot::default()
    });
    let field = row(BOMB, 52, "CompletionState", 1086860633, &uint(1, 4));
    let mut numbers = decoder()
        .analytics(tables.packet_schema(), &field, Main)
        .unwrap()
        .unwrap();
    let sample = numbers.pop().unwrap();
    assert_eq!(
        (
            sample.raw,
            sample.bit_offset,
            sample.bit_count,
            sample.label
        ),
        (1, 0, 4, None)
    );
    let supported = CompletionEvidence {
        winners: WinnerWrites::BothAgree,
        checkpoints: 16,
        round_starts: 16,
        played_rounds: Some(16),
        deciding_win: true,
        surrender_awards: Some(false),
        tied: false,
        draw_vote_passed: false,
    };
    let mut counts = CompletionCounts::default();
    assert_eq!(
        counts.observe(&sample, supported).unwrap().label,
        Some("played_round_win")
    );
    assert_eq!(
        counts
            .observe(
                &sample,
                CompletionEvidence {
                    checkpoints: 15,
                    ..supported
                }
            )
            .unwrap()
            .label,
        None
    );
    assert_eq!(counts.observations.len(), 2);
    assert_eq!(sample.label, None);
    assert_eq!(
        decoder().analytics(tables.packet_schema(), &field, Checkpoint),
        Some(Err(Error::Scope))
    );
}

#[test]
fn round_edits_keep_their_respective_sparse_positions() {
    let tables = registry(Snapshot {
        groups: vec![
            Group::new(1, BOMB, 142)
                .field(81, "RoundResults", 1690573007)
                .field(85, "TeamResults", 2407415955)
                .field(87, "TeamNumber", 2649477442)
                .field(89, "TeamOutcome", 188413519)
                .field(91, "RoundResult", 933158172)
                .field(92, "EliminatedTeams", 2026293610)
                .field(93, "EliminatedTeams", 2200299280),
        ],
        ..Snapshot::default()
    });
    let teams = array(2, &[(1, vec![(87, uint(2, 32)), (89, uint(4, 3))])]);
    let eliminated = array(1, &[(0, vec![(93, guid(72))])]);
    let rounds = array(
        8,
        &[(7, vec![(85, teams), (91, uint(6, 4)), (92, eliminated)])],
    );
    let field = row(BOMB, 81, "RoundResults", 1690573007, &rounds);
    let update = decoder()
        .array(tables.packet_schema(), &field, Main)
        .unwrap()
        .unwrap();
    let round = update.round_results().unwrap().next().unwrap();
    assert_eq!(
        (round.index, round.round_result, round.winning_team),
        (7, Some(6), None)
    );
    let team = round.teams().unwrap().next().unwrap();
    assert_eq!(
        (team.index, team.number, team.outcome),
        (1, Some(2), Some(4))
    );
    assert_eq!(
        round.eliminated_teams().unwrap().collect::<Vec<_>>(),
        [(0, 72)]
    );
    assert!(update.casts().is_none());
}

#[test]
fn nonfinite_patch_locations_are_gaps_with_per_coordinate_counts() {
    let path = "/Game/Characters/AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch.Patch_Aggrobot_C_ExplodeyPatch_C";
    let tables = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 36)
                .field(32, "Patch Locations_0", 3532098156)
                .field(33, "Patch Locations_0", 813012124),
        ],
        ..Snapshot::default()
    });
    let point = |v: [f64; 3]| v.map(|n| uint(n.to_bits(), 64)).concat();
    let finite = point([1., 2., 3.]);
    let gap = point([f64::NAN, f64::NEG_INFINITY, f64::INFINITY]);
    let data = array(9, &[(0, vec![(33, finite)]), (8, vec![(33, gap)])]);
    let field = row(path, 32, "Patch Locations_0", 3532098156, &data);
    let schema = tables.packet_schema();
    let counts = decoder()
        .patch_point_counts(schema, &field, Main)
        .unwrap()
        .unwrap();
    assert_eq!((counts.finite, counts.gaps), (1, 1));
    let [x, y, z] = counts.lanes;
    assert_eq!((x.nan, y.negative_infinity, z.positive_infinity), (1, 1, 1));
    let array = decoder().array(schema, &field, Main).unwrap().unwrap();
    let points = array.points().unwrap().collect::<Vec<_>>();
    assert_eq!(points[0].coordinates.unwrap().to_array(), [1., 2., 3.]);
    assert_eq!((points[1].index, points[1].coordinates), (8, None));
}

#[test]
fn ground_fragments_need_the_cache_and_registered_outer() {
    let group = "/Script/DynamicVolume.GroundVolumeComponent";
    let cache = "/Script/DynamicVolume.GroundVolumeComponent_ClassNetCache";
    let mut snapshot = Snapshot {
        groups: vec![
            Group::new(1, group, 46)
                .field(24, "bIsActive", 518428974)
                .field(25, "Status", 2380676387),
            Group::new(2, cache, 2).field(0, "FragmentInfo", 2225407835),
        ],
        guids: vec![Guid::new(68, 66, "GroundVolume")],
    };
    let mut fragment = vec![true];
    for word in [10, 9, 0, 1, 43] {
        fragment.uint(word, 32);
    }
    members(&mut fragment, &[(24, vec![true]), (25, uint(3, 3))]);
    let wire = calls(2, &[(0, fragment)]);
    let mut field = row(
        group,
        0,
        vrf_decode::wire::UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
        0,
        &wire,
    );
    field.compatible_checksum = None;
    field.object_net_guid = Some(68);
    let read = |s| {
        decoder()
            .ground_volume(registry(s).packet_schema(), &field, Main)
            .unwrap()
    };
    let entries = read(snapshot.clone()).unwrap();
    let change = &entries[0].changes[0];
    assert_eq!((change.replication_id, change.active), (43, Some(true)));
    assert_eq!(reflection::fragment_status(change).unwrap().value, 3);
    snapshot.groups.pop();
    assert_eq!(read(snapshot), Err(Error::Declaration));
}

#[test]
fn aliases_require_independent_evidence_and_leave_unnamed_rows_intact() {
    let path = "/Script/ShooterGame.ModeComponent";
    let tables = registry(Snapshot {
        groups: vec![Group::new(1, path, 4).field(3, "NumModes", 2831944953)],
        guids: vec![Guid::new(68, 66, "BurstMode")],
    });
    let decoder = aliases::Decoder::for_branch(RELEASE).unwrap();
    let mut field = row("BurstMode", 3, "", 0, &uint(2, 32));
    field.field_name = None;
    field.compatible_checksum = None;
    field.object_net_guid = Some(68);
    let parsed = decoder
        .decode(tables.packet_schema(), &field, Main)
        .unwrap()
        .unwrap();
    assert_eq!(parsed.paths, &[path]);
    assert_eq!(parsed.value, aliases::Value::NumModes(2));
    assert!(!parsed.declared);
    assert!(field.field_name.is_none());
    field.actor_net_guid = 72;
    assert_eq!(
        decoder.decode(tables.packet_schema(), &field, Main),
        Some(Err(aliases::Error::Component))
    );
}

fn execute(
    base: &str,
    slots: u32,
    h: u32,
    name: &str,
    crc: u32,
    args: &[(&str, u32, BitBuf)],
) -> reflection::MethodCall {
    let cache = format!("{base}_ClassNetCache");
    let params = format!("{base}:{name}");
    let mut group = Group::new(2, params.as_str(), args.len() as u32 + 1);
    let mut rows = Vec::new();
    let mut payload = Vec::new();
    for (j, (arg, code, wire)) in args.iter().enumerate() {
        group = group.field(j as u32, arg, *code);
        let mut field = row(&cache, h, &format!("{name}.{arg}"), *code, wire);
        field.object_net_guid = Some(68);
        rows.push(field);
        payload.push((j as u32, wire.clone()));
    }
    let tables = registry(Snapshot {
        groups: vec![Group::new(1, cache, slots).field(h, name, crc), group],
        ..Snapshot::default()
    });
    let (wire, n) = layout(&payload).finish();
    decoder()
        .method_call(tables.packet_schema(), Main, &rows, &wire, n)
        .unwrap()
}

#[test]
fn method_views_and_request_counts_use_the_transmitted_state() {
    let call = execute(
        "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C",
        13,
        1,
        "BombDefuseCheckpointReachedRPC",
        1958841084,
        &[
            ("Defuser", 1324040165, guid(22)),
            ("CheckpointNumber", 4019761052, uint(1, 32)),
            ("Progress", 1974666688, uint(0.5_f64.to_bits(), 64)),
        ],
    );
    assert_eq!(
        call.bomb_event(),
        Some(reflection::BombEvent::DefuseCheckpoint {
            defuser: 22,
            number: 1,
            progress: 0.5
        })
    );
    let mut counts = RequestCounts::default();
    assert!(counts.observe(&call).is_none());
    for (id, expected) in [(300, Some("requested_gun_present")), (0, None)] {
        let call = execute(
            "/Script/ShooterGame.GunRequestComponent",
            3,
            2,
            "NetMulticastMakeGunRequest",
            1542813171,
            &[
                ("RequestedGun", 2534735593, guid(id)),
                ("RequestState", 2305320373, uint(1, 2)),
            ],
        );
        assert_eq!(call.unique_argument("RequestState").unwrap().handle, 1);
        assert_eq!(
            counts.observe(&call),
            Some(RequestState {
                method: RequestMethod::Make,
                raw: 1,
                label: expected
            })
        );
    }
    assert_eq!(counts.observations.len(), 2);
}
