#![forbid(unsafe_code)]

use super::{STATE, support::PLAYER};
use vrf_data::{BuildId, Scope, client};
use vrf_engine::{ReplayEvent, ReplayReader, Routes};
use vrf_game::{
    melee,
    performance::{self, Reading},
    regions::{self, RegionKind},
};
use vrf_testkit::{
    BitBuf, Build, Replay,
    actor::{Actor, Spawn, Target},
    effects::{melee_hit, melee_rpc},
    event::EventKind,
    frame::Frame,
    packet::{Bunch, packet},
    replication::{calls, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const BUILD: Build = Build::V1311;
const BODY: &str = "/Game/Characters/Guide/Guide_PC.Guide_PC_C";
const TRACKER: &str = "/Script/ShooterGame.CalloutRegionTrackingComponent";
const WEAPON: &str = "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C";
const MELEE: &str = "/Script/ShooterGame.MeleeAttackStateComponent";
const STEPS: &str = "/Script/ShooterGame.FixedMoveTimeStepManagerComponent";
const SERVER_FRAME: &str = "MulticastUpdateServerPerformanceInfo";

fn schema() -> Snapshot {
    let build = BuildId::for_branch("++Ares-Core+release-13.11").unwrap();
    let size = client::body(BODY)
        .unwrap()
        .groups
        .slots(build, Scope::Main)
        .unwrap();
    let mut body = Group::new(2, BODY, size);
    for (h, name, crc) in client::ROLE_FIELDS {
        body = body.field(h, name, crc);
    }
    let mut snapshot = Snapshot {
        groups: vec![
            Group::new(1, PLAYER, 215)
                .field(15, "Ping", 1_482_599_241)
                .field(198, "SpawnedCharacter", 1_413_303_948),
            body,
            Group::new(3, TRACKER, 4).field(2, "CurrentRegion", 352_655_503),
            Group::new(4, WEAPON, 62)
                .field(11, "Owner", 1_022_089_157)
                .field(13, "Instigator", 220_456_479),
            Group::cache(5, MELEE, 2).field(1, "MulticastHitImpact", 1_443_370_584),
            Group::new(6, format!("{MELEE}:MulticastHitImpact"), 3)
                .field(0, "HitResult", 39_301_996)
                .field(1, "bWasBackstab", 1_816_745_053),
            Group::new(7, STATE, 164)
                .field(
                    36,
                    "bShouldPerformanceInstabilityTrackingBeEnabled",
                    2_431_377_823,
                )
                .field(91, "NetServerMaxTickRate", 2_116_685_603),
            Group::cache(8, STATE, 36).field(29, SERVER_FRAME, 3_280_578_630),
            Group::new(
                9,
                format!("/Script/ShooterGame.ShooterGameState:{SERVER_FRAME}"),
                2,
            )
            .field(0, "ServerFrameTimeMs", 1_136_026_074),
            Group::new(10, STEPS, 8).field(2, "FixedMoveTimeStepsPerSecond", 1_023_431_539),
        ],
        guids: vec![
            Guid::new(32, 22, "CalloutRegionTracker"),
            Guid::new(34, 26, "MeleeAttackState1"),
            Guid::new(35, 0, MELEE),
            Guid::new(36, 28, "FixedMoveTimeStepManagerComponent"),
            Guid::new(37, 0, STEPS),
            Guid::new(41, 0, "PersistentLevel"),
            Guid::new(43, 41, "CalloutRegion_A_Main"),
            Guid::new(45, 41, "CalloutRegion_A_Site"),
            Guid::new(47, 41, "CalloutRegion_A_Site"),
            Guid::new(49, 41, "CalloutRegion_RedactedText"),
            Guid::new(51, 41, "UnrelatedText"),
            Guid::new(53, 41, "CalloutRegion_/invalid"),
            Guid::new(301, 303, "M_Test"),
            Guid::new(303, 0, "/Game/Environment/PhysicalMaterials/M_Test"),
            Guid::new(502, 500, "Box"),
        ],
    };
    for (n, class) in [(3, PLAYER), (7, BODY), (11, WEAPON), (15, STATE)] {
        let (package, leaf) = class.split_once('.').unwrap();
        snapshot.guids.push(Guid::new(n, 0, package));
        snapshot
            .guids
            .push(Guid::new(n + 2, n, format!("Default__{leaf}")));
    }
    snapshot
}

fn spawn(archetype: u32) -> Option<Spawn> {
    Some(Spawn {
        archetype,
        ..Default::default()
    })
}

fn player() -> Actor {
    Actor::new(BUILD, 2, 20)
}
fn pawn() -> Actor {
    Actor::new(BUILD, 3, 22)
}
fn weapon() -> Actor {
    Actor::new(BUILD, 6, 26)
}
fn server() -> Actor {
    Actor::new(BUILD, 7, 28)
}

fn region(id: u32) -> BitBuf {
    pawn().block(Target::Stable(32), true, &layout(&[(2, guid(id))]))
}

fn start(schema: &Snapshot) -> Frame {
    let mut frame = Frame::new(1.);
    frame
        .schema(schema)
        .bunch(player().open(spawn(5), &player().properties(&[(198, guid(22))])))
        .bunch(pawn().open(spawn(9), &region(43)));
    frame
}

fn sample_replay(frames: &[Frame]) -> Vec<u8> {
    let mut file = Replay::stored(BUILD);
    let mut data = Vec::new();
    for frame in frames {
        frame.write_to(&mut data);
    }
    file.event(&EventKind::RoundStarted(0).at(1000));
    file.data(0, 60000, &data);
    file.finish()
}

fn write_region(seconds: f32, id: u32) -> Frame {
    let mut frame = Frame::new(seconds);
    frame.bunch(pawn().update(region(id)));
    frame
}

fn hits(entries: &[(u32, BitBuf)]) -> BitBuf {
    weapon().block(
        Target::Subobject {
            id: 34,
            class: 35,
            outer: None,
        },
        false,
        &calls(2, entries),
    )
}

fn arm(frame: &mut Frame) {
    let state = Actor::new(BUILD, 4, 24);
    let target = Actor::new(BUILD, 5, 500);
    frame
        .bunch(state.open(spawn(5), &state.properties(&[(198, guid(500))])))
        .bunch(target.open(spawn(9), &[]))
        .bunch(weapon().open(
            spawn(13),
            &weapon().properties(&[(11, guid(22)), (13, guid(22))]),
        ));
}

fn server_settings() -> BitBuf {
    let mut settings = server().properties(&[(36, vec![false]), (91, uint(128, 32))]);
    settings.extend(server().block(
        Target::Subobject {
            id: 36,
            class: 37,
            outer: None,
        },
        true,
        &layout(&[(2, uint(120, 8))]),
    ));
    settings
}

fn server_samples(ms: &[f32]) -> BitBuf {
    let calls: Vec<_> = ms.iter().map(|&v| (29, layout(&[(0, float(v))]))).collect();
    server().calls(36, &calls)
}

#[test]
fn empty_and_invalid_streams() {
    let bytes = Replay::new(Build::V1311).finish();
    assert_eq!(
        regions::read_bytes(&bytes).unwrap().value,
        Default::default()
    );
    assert_eq!(melee::read_bytes(&bytes).unwrap().value, Default::default());
    assert_eq!(
        performance::read_bytes(&bytes).unwrap().value,
        Default::default()
    );
    assert!(regions::read_bytes(&[]).is_err());
    assert!(melee::read_bytes(&[]).is_err());
    assert!(performance::read_bytes(&[]).is_err());
}

#[test]
fn region_changes_require_adjacent_positive_distinct_proven_writes() {
    let mut frames = vec![start(&schema())];
    for (ms, id) in [
        (2., 43),
        (3., 45),
        (4., 47),
        (5., 0),
        (6., 43),
        (7., 51),
        (8., 45),
        (9., 55),
        (10., 43),
        (10., 45),
        (11., 53),
        (12., 49),
    ] {
        frames.push(write_region(ms, id));
    }
    let report = regions::read_bytes(&sample_replay(&frames)).unwrap().value;
    assert_eq!(report.refused, 0);
    assert_eq!(report.identity_error, None);
    assert_eq!(report.observations.len(), frames.len());
    let observations = &report.observations;
    // The actor opens in the first write's packet.
    assert_eq!(observations[0].player_state_ref, None);
    assert_eq!(observations[1].player_state_ref, Some(20));
    assert_eq!(
        observations[1].callout_leaf.as_deref(),
        Some("CalloutRegion_A_Main")
    );
    assert_eq!(
        (observations[4].kind, observations[4].region_ref),
        (RegionKind::Reset, 0)
    );
    assert_eq!(observations[4].player_state_ref, Some(20));
    assert_eq!(observations[6].kind, RegionKind::Other);
    assert_eq!(observations[8].kind, RegionKind::Unresolved);
    assert_eq!(observations[11].kind, RegionKind::Other);
    assert_eq!(observations[12].callout_leaf, None);
    assert_eq!(report.transitions.len(), 1);
    let t = report.transitions[0];
    assert_eq!((t.previous_index, t.next_index), (1, 2));
    assert_eq!((t.previous_region_ref, t.next_region_ref), (43, 45));
    assert_eq!(
        (t.round_number, t.player_state_ref, t.time_ms),
        (0, 20, 3000)
    );
    assert_eq!(t.packet_id, observations[2].source.packet_id);
    let json = report.to_json();
    assert!(json.contains(r#""kind":"Reset","callout_leaf":null"#));
    for hidden in [
        "RedactedText",
        "UnrelatedText",
        "invalid",
        "death",
        "/Game/",
    ] {
        assert!(!json.contains(hidden));
    }
}

#[test]
fn region_links_cannot_span_rounds_or_concurrent_respawns() {
    let mut replay = Replay::stored(BUILD);
    let mut concurrent = Frame::new(5.);
    concurrent.packet(packet(&[
        pawn().update(region(45)),
        player().update(player().properties(&[(198, guid(22))])),
    ]));
    let first = [start(&schema()).encode(), write_region(2., 43).encode()].concat();
    let second = [
        write_region(3., 45),
        write_region(4., 43),
        concurrent,
        write_region(6., 43),
        write_region(7., 45),
    ]
    .into_iter()
    .flat_map(|f| f.encode())
    .collect::<Vec<_>>();
    replay.data(0, 2000, &first);
    replay.data(2000, 7000, &second);
    // Late chunks must still break the chain at their timestamp.
    replay.event(&EventKind::RoundStarted(3).at(1000));
    replay.event(&EventKind::RoundStarted(4).at(3000));
    let report = regions::read_bytes(&replay.finish()).unwrap().value;
    assert_eq!(report.observations[4].player_state_ref, None);
    let changes: Vec<_> = report
        .transitions
        .iter()
        .map(|t| (t.time_ms, t.round_number))
        .collect();
    assert_eq!(changes, [(4000, 4), (7000, 4)]);
}

#[test]
fn melee_calls_preserve_wire_geometry_and_independent_flags() {
    let mut open = start(&schema());
    arm(&mut open);
    let mut frame = Frame::new(2.);
    frame.bunch(weapon().update(hits(&[
        (1, melee_rpc(&melee_hit(0x79, None), None)),
        (1, melee_rpc(&melee_hit(0x61, Some("Head")), Some(true))),
        (1, melee_rpc(&melee_hit(0x7f, Some("RedactedText")), None)),
    ])));
    let report = melee::read_bytes(&sample_replay(&[open, frame]))
        .unwrap()
        .value;
    assert_eq!(report.refused, 0);
    assert_eq!(report.impacts.len(), 3);
    let [first, second, last] = report.impacts.as_slice() else {
        unreachable!()
    };
    assert_eq!(first.source.actor_net_guid, 26);
    assert_eq!((first.round_number, first.source.time_ms), (Some(0), 2000));
    assert_eq!(
        (
            first.attacker_player_state_ref,
            first.victim_player_state_ref
        ),
        (Some(20), Some(24))
    );
    assert_eq!((first.was_backstab, first.bone_present), (None, false));
    assert_eq!(first.hit.physical_material_net_guid, 301);
    assert_eq!(
        (first.hit.actor_net_guid, first.hit.component_net_guid),
        (500, 502)
    );
    assert_eq!(first.hit.location, [360, -7, 9]);
    assert_eq!(first.hit.impact_point(), [390, -7, 9]);
    assert_eq!(first.hit.normal, [-32767, 0, 0]);
    assert_eq!(second.was_backstab, Some(true));
    assert_eq!(second.hit.bone_name.as_deref(), Some("Head"));
    assert_eq!(second.hit.impact_normal(), [0, 32767, 0]);
    assert!(last.bone_present);
    assert_eq!(last.hit.bone_name, None);
    assert_eq!(last.hit.impact_point(), last.hit.location);
    assert_eq!(last.field_row_ordinal, first.field_row_ordinal + 3);
    let json = report.to_json();
    assert!(json.contains(r#""was_backstab":null"#));
    assert!(json.contains(r#""was_backstab":true"#));
    assert!(!json.contains("RedactedText"));
    assert!(!json.contains("damage"));
    assert!(!json.contains("kill"));
}

#[test]
fn performance_keeps_raw_values_separate_and_counts_repeated_writes() {
    let second = Actor::new(BUILD, 4, 24);
    let mut open = start(&schema());
    open.bunch(second.open(spawn(5), &second.properties(&[(15, uint(12, 16))])))
        .bunch(server().open(spawn(17), &server_settings()));
    let mut samples = Frame::new(2.);
    for raw in (0..19).rev().chain([65_535]) {
        samples.bunch(player().update(player().properties(&[(15, uint(raw, 16))])));
    }
    samples
        .bunch(second.update(second.properties(&[(15, uint(12, 16))])))
        .bunch(server().update(server_samples(&[16.25, 4., 6.5, 10.5])));
    let report = performance::read_bytes(&sample_replay(&[open, samples]))
        .unwrap()
        .value;
    assert_eq!(report.refused, 0);
    assert_eq!(report.observations.len(), 29);
    assert_eq!(report.players.len(), 2);
    assert_eq!(report.players[0].player_state_ref, 20);
    let raw = report.players[0].raw_ping;
    assert_eq!(
        (raw.sample_count, raw.min, raw.median, raw.p95, raw.max),
        (20, 0, 9.5, 18, 65_535)
    );
    let raw = report.players[1].raw_ping;
    assert_eq!(
        (raw.sample_count, raw.min, raw.median, raw.p95, raw.max),
        (2, 12, 12., 12, 12)
    );
    let stats = report.server_frame_time_ms.unwrap();
    assert_eq!(
        (
            stats.sample_count,
            stats.min,
            stats.median,
            stats.p95,
            stats.max
        ),
        (4, 4., 8.5, 16.25, 16.25)
    );
    let before: Vec<_> = report.observations[..4].iter().map(|r| r.reading).collect();
    assert_eq!(
        before,
        [
            Reading::Ping {
                player_state_ref: 24,
                raw: 12
            },
            Reading::PerformanceInstabilityTrackingEnabled(false),
            Reading::NetServerMaxTickRate(128),
            Reading::FixedMoveTimeStepsPerSecond(120),
        ]
    );
    assert!(
        report
            .observations
            .windows(2)
            .all(|w| w[0].field_row_ordinal < w[1].field_row_ordinal
                && w[0].source.packet_id <= w[1].source.packet_id)
    );
    let json = report.to_json();
    assert!(json.contains(r#""raw_ping":65535"#));
    assert!(json.contains(r#""server_frame_time_ms":16.25"#));
    assert!(!json.contains("ping_ms"));
}

pub(super) fn combined() -> Vec<u8> {
    let schema = schema();
    let mut first = start(&schema);
    arm(&mut first);
    first.bunch(server().open(spawn(17), &server_settings()));
    let mut second = write_region(2., 43);
    second
        .bunch(player().update(player().properties(&[(15, uint(21, 16))])))
        .bunch(weapon().update(hits(&[(1, melee_rpc(&melee_hit(0x79, None), Some(true)))])))
        .bunch(server().update(server_samples(&[7.5])));
    let saved = Frame::new(2.)
        .bunch(player().open(
            spawn(5),
            &player().properties(&[(15, uint(999, 16)), (198, guid(22))]),
        ))
        .bunch(pawn().open(spawn(9), &region(0)))
        .bunch(server().open(spawn(17), &server_settings()))
        .encode();
    let mut replay = Replay::stored(BUILD);
    replay
        .event(&EventKind::RoundStarted(0).at(1000))
        .data(0, 2000, &[first.encode(), second.encode()].concat())
        .checkpoint(0, 2000, &schema.encode(&saved))
        .checkpoint(0, 2000, &schema.encode(&saved))
        .data(2000, 3000, &write_region(3., 45).encode());
    replay.finish()
}

#[test]
fn saved_writes_are_independent_and_visitors_share_one_walk() {
    let bytes = combined();
    let mut r = regions::Builder::default();
    let mut m = melee::Builder::default();
    let mut p = performance::Builder::default();
    let options = r.requirements().with_routes(m.requirements().routes());
    let summary = ReplayReader::new(options)
        .read(&bytes, &mut |event: ReplayEvent<'_>| {
            r.observe(&event)?;
            m.observe(&event)?;
            p.observe(&event)
        })
        .unwrap();
    let r = r.finish(&summary).unwrap();
    let p = p.finish(&summary).unwrap();
    let m = m.finish(&summary).unwrap();
    assert_eq!(r, regions::read_bytes(&bytes).unwrap().value);
    assert_eq!(m, melee::read_bytes(&bytes).unwrap().value);
    assert_eq!(p, performance::read_bytes(&bytes).unwrap().value);
    assert_eq!(r.observations.len(), 5);
    assert_eq!(r.main().count(), 3);
    assert_eq!(r.checkpoint(0).count(), 1);
    assert_eq!(p.checkpoint(1).count(), 4);
    assert_eq!(p.checkpoint(2).count(), 0);
    for (index, row) in r.observations[2..4].iter().enumerate() {
        assert_eq!(row.checkpoint_index, Some(index as u32));
        assert_eq!(row.region_ref, 0);
        assert!(row.player_state_ref.is_none() && row.round_number.is_none());
    }
    assert_eq!(r.transitions.len(), 1);
    assert_eq!(
        (r.transitions[0].previous_index, r.transitions[0].next_index),
        (1, 4)
    );
    assert_eq!(
        p.observations
            .iter()
            .filter(|o| o.checkpoint_index.is_some())
            .count(),
        8
    );
    assert_eq!(p.players[0].raw_ping.sample_count, 1);
    assert_eq!(p.players[0].raw_ping.max, 21);
    assert_eq!(p.server_frame_time_ms.unwrap().sample_count, 1);
    assert_eq!(m.impacts.len(), 1);
    for json in [r.to_json(), m.to_json(), p.to_json()] {
        assert!(json.is_ascii() && json.ends_with("}\n"));
        assert!(!json.contains("checkpoint_id"));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn seekable_files_and_bytes_give_identical_histories() {
    let bytes = combined();
    let path = std::env::temp_dir().join(format!("vrf-game-j1-{}.bin", std::process::id()));
    let mut file = std::fs::File::create_new(&path).unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    drop(file);
    let r = regions::read_path(&path);
    let m = melee::read_path(&path);
    let p = performance::read_path(&path);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(r.unwrap().value, regions::read_bytes(&bytes).unwrap().value);
    assert_eq!(m.unwrap().value, melee::read_bytes(&bytes).unwrap().value);
    assert_eq!(
        p.unwrap().value,
        performance::read_bytes(&bytes).unwrap().value
    );
}

#[test]
fn partial_walk_and_missing_companions_fail_closed() {
    let bytes = combined();
    let reader = ReplayReader::default();
    assert!(reader.project(&bytes, regions::Builder::default()).is_err());
    assert!(
        reader
            .project(&bytes, performance::Builder::default())
            .is_err()
    );
    assert!(reader.project(&bytes, melee::Builder::default()).is_err());
    let mut r = regions::Builder::default();
    let mut p = performance::Builder::default();
    let mut m = melee::Builder::default();
    let reader = ReplayReader::new(
        r.requirements()
            .with_routes(Routes::only(melee::Builder::WIRE_ROUTES)),
    );
    let summary = reader
        .read(&bytes, &mut |e: ReplayEvent<'_>| {
            if !matches!(e, ReplayEvent::ContainerEvent(_)) {
                r.observe(&e)?;
                p.observe(&e)?;
                m.observe(&e)?;
            }
            Ok::<_, regions::Error>(())
        })
        .unwrap();
    assert_eq!(r.finish(&summary), Err(regions::Error::Incomplete));
    assert_eq!(p.finish(&summary), Err(performance::Error::Incomplete));
    assert_eq!(m.finish(&summary), Err(melee::Error::Incomplete));
}

#[test]
fn conflicting_and_invalid_identities_only_remove_attribution() {
    let other = Actor::new(BUILD, 4, 24);
    for failure in 0..4 {
        let mut declarations = schema();
        match failure {
            0 => {
                declarations.groups[1].fields.remove(&12);
            }
            1 => {
                declarations.groups[1].slots += 1;
            }
            2 => {
                declarations.groups[0]
                    .fields
                    .get_mut(&198)
                    .unwrap()
                    .checksum ^= 1;
            }
            _ => {}
        }
        let mut open = start(&declarations);
        if failure == 3 {
            open.bunch(other.open(spawn(5), &other.properties(&[(198, guid(22))])));
        }
        let bytes = sample_replay(&[open, write_region(2., 43), write_region(3., 45)]);
        let h = regions::read_bytes(&bytes).unwrap().value;
        assert_eq!(h.observations.len(), 3);
        assert!(
            h.observations
                .iter()
                .all(|row| row.player_state_ref.is_none())
        );
        assert!(h.transitions.is_empty());
        assert_eq!(h.identity_error.is_some(), failure == 2);
    }
}

#[test]
fn a_rejected_region_write_breaks_adjacency() {
    let mut invalid = Frame::new(3.);
    // An overlong packed zero cannot masquerade as a genuine reset.
    let invalid_value = uint(1, 16);
    invalid.bunch(pawn().update(pawn().block(
        Target::Stable(32),
        true,
        &layout(&[(2, invalid_value)]),
    )));
    let bytes = sample_replay(&[
        start(&schema()),
        write_region(2., 43),
        invalid,
        write_region(4., 45),
    ]);
    let h = regions::read_bytes(&bytes).unwrap().value;
    assert_eq!((h.refused, h.observations.len()), (1, 3));
    assert!(h.transitions.is_empty());
}

#[test]
fn unrelated_melee_targets_and_changed_owners_stay_unattributed() {
    let mut open = start(&schema());
    let block = hits(&[(1, melee_rpc(&melee_hit(0x79, None), None))]);
    open.bunch(weapon().open(
        spawn(13),
        &weapon().properties(&[(11, guid(22)), (13, guid(22))]),
    ));
    let mut frame = Frame::new(2.);
    frame
        .bunch(weapon().update(block.clone()))
        .bunch(weapon().update(weapon().properties(&[(11, guid(0))])))
        .bunch(weapon().update(block.clone()))
        .bunch(weapon().update([weapon().properties(&[(11, guid(22))]), block].concat()));
    let h = melee::read_bytes(&sample_replay(&[open, frame]))
        .unwrap()
        .value;
    assert_eq!(h.impacts.len(), 3);
    assert!(
        h.impacts
            .iter()
            .all(|i| i.victim_player_state_ref.is_none())
    );
    assert_eq!(h.impacts[0].attacker_player_state_ref, Some(20));
    assert_eq!(h.impacts[1].attacker_player_state_ref, None);
    assert_eq!(h.impacts[2].attacker_player_state_ref, None);
}

#[test]
fn malformed_or_misdeclared_melee_calls_are_not_reconstructed_from_neighbors() {
    for error in 0..4 {
        let mut decls = schema();
        match error {
            0 => {
                decls.groups[5].fields.get_mut(&0).unwrap().checksum ^= 1;
            }
            1 => {
                decls.groups[5].fields.get_mut(&1).unwrap().checksum ^= 1;
            }
            2 => {
                decls.guids[1].outer = 22;
            }
            _ => {}
        }
        let mut frame = start(&decls);
        arm(&mut frame);
        frame.bunch(weapon().update(hits(&[
            (1, melee_rpc(&melee_hit(0x79, None), Some(error != 3))),
            (1, melee_rpc(&melee_hit(0x79, None), None)),
        ])));
        let h = melee::read_bytes(&sample_replay(&[frame])).unwrap().value;
        assert_eq!(h.refused as usize + h.impacts.len(), 2);
        assert_eq!(h.impacts.len(), usize::from(error == 1 || error == 3));
        assert!(h.impacts.iter().all(|i| i.was_backstab.is_none()));
    }
}

#[test]
fn invalid_or_misdeclared_measurements_never_enter_statistics() {
    let mut open = start(&schema());
    open.bunch(player().update(player().properties(&[(15, uint(1, 8))])))
        .bunch(server().open(spawn(17), &server_samples(&[f32::INFINITY, f32::NAN, 6.])));
    let h = performance::read_bytes(&sample_replay(&[open]))
        .unwrap()
        .value;
    assert_eq!(h.refused, 3);
    assert_eq!(h.observations.len(), 1);
    assert!(h.players.is_empty());
    assert_eq!(h.server_frame_time_ms.unwrap().median, 6.);
    let mut decls = schema();
    decls.groups[0].slots = 214;
    decls.groups[7].fields.get_mut(&29).unwrap().checksum ^= 1;
    let mut frame = start(&decls);
    frame
        .bunch(player().update(player().properties(&[(15, uint(1, 16))])))
        .bunch(server().open(spawn(17), &server_samples(&[8.])));
    let h = performance::read_bytes(&sample_replay(&[frame]))
        .unwrap()
        .value;
    assert!(h.observations.is_empty());
    assert_eq!(h.refused, 2);
    assert!(h.server_frame_time_ms.is_none());
}

#[test]
fn all_measured_ping_and_server_receiver_shapes() {
    const SWIFT_PLAYER: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
    const SWIFT_STATE: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
    const SKIRMISH_PLAYER: &str =
        "/Game/GameModes/Skirmish/SkirmishPlayerState.SkirmishPlayerState_C";
    const SKIRMISH_STATE: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
    const OBSERVER: &str =
        "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";
    let receiver = |class: &str, groups| {
        let (package, leaf) = class.split_once('.').unwrap();
        Snapshot {
            groups,
            guids: vec![
                Guid::new(3, 0, package),
                Guid::new(5, 3, format!("Default__{leaf}")),
            ],
        }
    };
    for (class, size) in [
        (PLAYER, 212),
        (PLAYER, 215),
        (PLAYER, 227),
        (SWIFT_PLAYER, 215),
        (SWIFT_PLAYER, 227),
        (SKIRMISH_PLAYER, 215),
        (OBSERVER, 39),
    ] {
        let group = Group::new(1, class, size).field(15, "Ping", 1_482_599_241);
        let mut frame = Frame::new(1.);
        frame
            .schema(&receiver(class, vec![group]))
            .bunch(player().open(spawn(5), &player().properties(&[(15, uint(123, 16))])));
        let h = performance::read_bytes(&sample_replay(&[frame]))
            .unwrap()
            .value;
        assert_eq!((h.refused, h.players.len()), (0, 1), "{class} {size}");
        assert_eq!(h.players[0].raw_ping.max, 123);
    }
    for (class, slots, tick, rpc_slots, call) in [
        (STATE, 135, 77, 34, 27),
        (STATE, 142, 77, 34, 27),
        (STATE, 149, 76, 36, 29),
        (STATE, 150, 77, 36, 29),
        (STATE, 154, 77, 36, 29),
        (STATE, 156, 84, 36, 29),
        (STATE, 158, 85, 36, 29),
        (STATE, 161, 88, 36, 29),
        (STATE, 164, 91, 36, 29),
        (SWIFT_STATE, 142, 77, 34, 27),
        (SWIFT_STATE, 149, 76, 36, 29),
        (SWIFT_STATE, 150, 77, 36, 29),
        (SWIFT_STATE, 154, 77, 36, 29),
        (SWIFT_STATE, 156, 84, 36, 29),
        (SWIFT_STATE, 161, 88, 36, 29),
        (SKIRMISH_STATE, 130, 77, 33, 26),
    ] {
        let groups = vec![
            Group::new(1, class, slots)
                .field(
                    36,
                    "bShouldPerformanceInstabilityTrackingBeEnabled",
                    2_431_377_823,
                )
                .field(tick, "NetServerMaxTickRate", 2_116_685_603),
            Group::cache(2, class, rpc_slots).field(call, SERVER_FRAME, 3_280_578_630),
            Group::new(
                3,
                format!("/Script/ShooterGame.ShooterGameState:{SERVER_FRAME}"),
                2,
            )
            .field(0, "ServerFrameTimeMs", 1_136_026_074),
        ];
        let mut frame = Frame::new(1.);
        let props = server().properties(&[(36, vec![true]), (tick, uint(60, 32))]);
        let sample = server().calls(rpc_slots, &[(call, layout(&[(0, float(12.5))]))]);
        frame
            .schema(&receiver(class, groups))
            .bunch(server().open(spawn(5), &[props, sample].concat()));
        let h = performance::read_bytes(&sample_replay(&[frame]))
            .unwrap()
            .value;
        let readings: Vec<_> = h.main().map(|o| o.reading).collect();
        assert_eq!(
            readings,
            [
                Reading::PerformanceInstabilityTrackingEnabled(true),
                Reading::NetServerMaxTickRate(60),
                Reading::ServerFrameTimeMs(12.5),
            ],
            "{class} {slots}"
        );
    }
}

#[test]
fn a_wake_or_a_new_spawn_restarts_region_adjacency() {
    let mut sleep = Frame::new(3.);
    sleep.bunch(Bunch::close(pawn().channel, 1));
    let mut wake = Frame::new(4.);
    wake.bunch(pawn().open(spawn(9), &[]));
    let mut respawn = Frame::new(7.);
    respawn.bunch(player().update(player().properties(&[(198, guid(22))])));
    let frames = [
        start(&schema()),
        write_region(2., 43),
        sleep,
        wake,
        write_region(5., 45),
        write_region(6., 43),
        respawn,
        write_region(8., 45),
        write_region(9., 43),
    ];
    let h = regions::read_bytes(&sample_replay(&frames)).unwrap().value;
    assert_eq!(h.observations.len(), 6);
    assert!(h.main().skip(1).all(|o| o.player_state_ref == Some(20)));
    let changes: Vec<_> = h.transitions.iter().map(|t| t.time_ms).collect();
    assert_eq!(changes, [6000, 9000]);

    let mut no_rounds = Replay::stored(BUILD);
    let data: Vec<_> = frames.iter().flat_map(|f| f.encode()).collect();
    no_rounds.data(0, 9000, &data);
    let h = regions::read_bytes(&no_rounds.finish()).unwrap().value;
    assert_eq!(h.observations.len(), 6);
    assert!(h.main().all(|o| o.round_number.is_none()));
    assert!(h.transitions.is_empty());
}

#[test]
fn melee_roles_are_rechecked_independently_for_each_impact() {
    let mut open = start(&schema());
    arm(&mut open);
    let impact = || weapon().update(hits(&[(1, melee_rpc(&melee_hit(0x79, None), None))]));
    let mut frame = Frame::new(2.);
    frame
        .bunch(impact())
        .bunch(weapon().update(weapon().properties(&[(13, guid(500))])))
        .bunch(impact())
        .bunch(weapon().update(weapon().properties(&[(13, guid(22))])))
        .bunch(Actor::new(BUILD, 5, 500).destroy())
        .bunch(impact())
        .bunch(Bunch::close(weapon().channel, 1))
        .bunch(weapon().open(spawn(13), &[]))
        .bunch(impact());
    let h = melee::read_bytes(&sample_replay(&[open, frame]))
        .unwrap()
        .value;
    let roles: Vec<_> = h
        .impacts
        .iter()
        .map(|i| (i.attacker_player_state_ref, i.victim_player_state_ref))
        .collect();
    assert_eq!(
        roles,
        [
            (Some(20), Some(24)),
            (None, Some(24)),
            (Some(20), None),
            (None, None),
        ]
    );
    assert_eq!(h.refused, 0);
}
