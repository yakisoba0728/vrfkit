#![forbid(unsafe_code)]

use super::support::PLAYER;
use std::io::Cursor;
use vrf_game::spotting::{read_spotting, read_spotting_reader};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, SpawnVector},
    event::EventKind,
    frame::Frame,
    replication::{guid, layout},
    schema::{Group, Guid, Snapshot},
};

const PC: &str = "/Game/Characters/Guide/Guide_PC.Guide_PC_C";
const PACK: &str = "/Game/Characters/Guide/S0/Ability_X/Pawn_Guide_X_Pack.Pawn_Guide_X_Pack_C";
const BOT: &str = "/Game/Characters/Clay/S0/Ability_E/Pawn_Clay_E_Boomba.Pawn_Clay_E_Boomba_C";
const SNAP: &str = "MulticastApplyLastSeenMinimapSnapshot";
const PULSE: &str = "MultiCastSetMinimapPulse";

fn schema(crc: u32) -> Snapshot {
    let mut schema = Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, PLAYER, 199).field(198, "SpawnedCharacter", 1_413_303_948),
            Group::new(2, PC, 15).field(14, "PlayerState", 3_964_024_390),
            Group::cache(3, PC, 17).field(8, SNAP, crc),
            Group::new(4, format!("/Script/ShooterGame.ShooterCharacter:{SNAP}"), 3)
                .field(0, "SnapshotLocation", 1_209_804_392)
                .field(1, "SnapshotFacing", 4_100_644_276),
            Group::new(5, PACK, 14)
                .field(10, "ReplicatedMovement", 2_749_104_612)
                .field(13, "Instigator", 220_456_479),
            Group::cache(6, PACK, 17).field(0, PULSE, 1_174_203_144),
            Group::new(7, format!("{PACK}:{PULSE}"), 2).field(0, "Pulsate", 3_211_685_722),
            Group::cache(8, BOT, 17).field(0, PULSE, 1_174_203_144),
        ],
    };
    for (id, class) in [(3, PLAYER), (7, PC), (11, PACK), (15, BOT)] {
        let (package, leaf) = class.split_once('.').unwrap();
        schema.guids.push(Guid::new(id, 0, package));
        schema
            .guids
            .push(Guid::new(id + 2, id, format!("Default__{leaf}")));
    }
    schema
}

fn spawn(archetype: u32) -> Option<Spawn> {
    Some(Spawn {
        archetype,
        location: Some(SpawnVector::Exact([45., -26., 70.])),
        ..Spawn::default()
    })
}

fn vector(xyz: [f64; 3]) -> BitBuf {
    let mut bits = BitBuf::new();
    for n in xyz {
        bits.f64(n);
    }
    bits
}

fn replay(crc: u32, snapshots: &[BitBuf]) -> Vec<u8> {
    let build = Build::V1311;
    let state = Actor::new(build, 2, 20);
    let pc = Actor::new(build, 3, 22);
    let pack = Actor::new(build, 4, 24);
    let bot = Actor::new(build, 5, 26);
    let calls: Vec<_> = snapshots.iter().map(|s| (8, s.clone())).collect();
    let mut frame = Frame::new(1.);
    frame
        .schema(&schema(crc))
        .bunch(state.open(spawn(5), &state.properties(&[(198, guid(22))])))
        .bunch(pc.open(spawn(9), &pc.properties(&[(14, guid(20))])))
        .bunch(pc.update(pc.calls(17, &calls)))
        .bunch(
            pack.open(
                spawn(13),
                &[
                    pack.properties(&[(13, guid(22))]),
                    pack.calls(17, &[(0, layout(&[(0, vec![true])]))]),
                ]
                .concat(),
            ),
        )
        .bunch(bot.open(spawn(17), &bot.calls(17, &[(0, layout(&[]))])));
    let later = Frame::new(2.)
        .bunch(pack.update(pack.calls(17, &[(0, layout(&[(0, vec![false])]))])))
        .encode();
    let mut input = Replay::new(build);
    input.data(0, 2000, &[frame.encode(), later].concat());
    // Container events can follow the records they describe.
    for (n, ms) in [(0, 1000), (1, 2000), (2, 3000)] {
        input.event(&EventKind::RoundStarted(n).at(ms));
    }
    input.finish()
}

#[test]
fn complete_calls_keep_wire_order_and_temporal_ownership() {
    let location = [24.5, -12., 81.];
    let call = |facing| layout(&[(0, vector(location)), (1, vector(facing))]);
    let bytes = replay(2_610_275_172, &[call([0., -1., 0.]), call([0., 0., 1.])]);
    let report = read_spotting(&bytes).unwrap().value;
    assert_eq!(
        report,
        read_spotting_reader(Cursor::new(&bytes)).unwrap().value
    );
    assert_eq!(report.summary.snapshot_count, 2);
    assert_eq!(report.summary.resolved_subjects, 2);
    assert_eq!(report.summary.rounds_with_spots, 1);
    let first = &report.snapshots[0];
    assert_eq!(
        (first.subject_actor_guid, first.subject_player),
        (22, Some(20))
    );
    assert_eq!(first.snapshot_location, Some(location));
    assert_eq!(first.snapshot_facing, Some(-90.));
    assert_eq!(first.round_number, Some(0));
    assert_eq!(first.time_ms, 1000);
    assert_eq!(report.snapshots[1].snapshot_facing, None);
    assert_eq!(
        report.snapshots[1].field_row_ordinal,
        first.field_row_ordinal + 2
    );
    assert_eq!(report.rounds[0].first_snapshot_index, Some(0));
    assert_eq!(report.rounds[0].first_spot_ms, Some(1000));
    assert_eq!(report.rounds[0].pulse_count, 2);
    assert_eq!(report.rounds[1].first_spot_ms, None);
    assert_eq!(report.rounds[1].first_pulse_ms, Some(2000));
    assert_eq!(report.rounds[2].pulse_count, 0);
    assert_eq!(report.summary.pulse_count, 3);
    assert_eq!(report.summary.resolved_owners, 2);
    let pulse = &report.pulses[0];
    assert_eq!((pulse.source_actor_guid, pulse.source_class), (24, PACK));
    assert_eq!(pulse.owner_player, Some(20));
    assert_eq!(pulse.location, Some([45., -26., 70.]));
    assert_eq!(pulse.pulsate, Some(true));
    assert_eq!(report.pulses[1].pulsate, None);
    assert_eq!(report.pulses[1].owner_player, None);
    assert_eq!(report.pulses[2].pulsate, Some(false));
    assert_eq!(report.pulses[2].location, None);
    let json = report.to_json();
    assert!(json.contains(r#""snapshot_facing":-90,"facing_vector":[0,-1,0]"#));
    assert!(json.contains(r#""owner_player":null,"pulsate":null"#));
    assert!(json.is_ascii() && json.ends_with('\n'));
}

#[test]
fn incomplete_or_mismatched_calls_do_not_manufacture_spots() {
    let location = (0, vector([1., 2., 3.]));
    let facing = (1, vector([1., 0., 0.]));
    let cases = [
        replay(0, &[layout(&[location.clone(), facing.clone()])]),
        replay(
            2_610_275_172,
            &[
                layout(&[location]),
                layout(std::slice::from_ref(&facing)),
                layout(&[(0, vector([0., f64::NAN, 0.])), facing]),
            ],
        ),
    ];
    for bytes in cases {
        let report = read_spotting(&bytes).unwrap().value;
        assert!(report.snapshots.is_empty());
        assert_eq!(report.summary.pulse_count, 3);
        assert!(report.rounds.iter().all(|r| r.first_spot_ms.is_none()));
    }
}

#[test]
fn empty_stream_and_invalid_container() {
    let bytes = Replay::new(Build::V1311).finish();
    let report = read_spotting(&bytes).unwrap().value;
    assert_eq!(report, Default::default());
    assert!(read_spotting(&[]).is_err());
}

#[test]
fn every_measured_receiver_shape_and_build() {
    use vrf_data::{BuildId, Scope, reflection::METHODS};
    let mut shapes = [0; 2];
    for m in METHODS.iter().filter(|m| matches!(m.name, SNAP | PULSE)) {
        let snapshot = m.name == SNAP;
        shapes[usize::from(!snapshot)] += 1;
        let class = m.receiver.strip_suffix("_ClassNetCache").unwrap();
        let (package, leaf) = class.split_once('.').unwrap();
        let mut schema = Snapshot {
            guids: vec![
                Guid::new(3, 0, package),
                Guid::new(5, 3, format!("Default__{leaf}")),
            ],
            groups: vec![Group::cache(1, class, m.slots).field(
                m.handle,
                m.name,
                m.compatible_checksum,
            )],
        };
        let args = if let Some(p) = m.parameters {
            let group = Group::new(2, p.path, p.slots);
            if snapshot {
                schema
                    .groups
                    .push(group.field(0, "SnapshotLocation", 1_209_804_392).field(
                        1,
                        "SnapshotFacing",
                        4_100_644_276,
                    ));
                layout(&[(0, vector([12., 34., 56.])), (1, vector([1., 0., 0.]))])
            } else {
                schema.groups.push(group.field(0, "Pulsate", 3_211_685_722));
                layout(&[(0, vec![true])])
            }
        } else {
            layout(&[])
        };
        for build in BuildId::ALL {
            let measured = m.coverage.contains(build, Scope::Main);
            let profile = Build::from_branch(build.branch()).unwrap();
            let actor = Actor::new(profile, 2, 20);
            let block = actor.calls(m.slots, &[(m.handle, args.clone())]);
            let frame = Frame::new(1.)
                .schema(&schema)
                .bunch(actor.open(spawn(5), &block))
                .encode();
            let mut input = Replay::new(profile);
            input.data(0, 1000, &frame);
            let report = read_spotting(&input.finish()).unwrap().value;
            assert_eq!(
                (report.snapshots.len(), report.pulses.len()),
                (
                    usize::from(measured && snapshot),
                    usize::from(measured && !snapshot)
                ),
                "{} {class} {:?}",
                build.version(),
                m.body,
            );
            assert!(report.rounds.is_empty());
            assert!(
                report
                    .snapshots
                    .iter()
                    .all(|e| e.round_number.is_none() && e.subject_player.is_none())
            );
        }
    }
    assert_eq!(shapes, [53, 18]);
}

#[test]
fn position_and_instigator_follow_preceding_writes_only() {
    let build = Build::V1311;
    let state = Actor::new(build, 2, 20);
    let pc = Actor::new(build, 3, 22);
    let pack = Actor::new(build, 4, 24);
    let pulse = pack.calls(17, &[(0, layout(&[(0, vec![true])]))]);
    let mut movement = vec![false; 4];
    movement
        .quantized_vector([125, -250, 775], true)
        .rotator([None; 3], 16)
        .quantized_vector([0; 3], true);
    let block = [
        pulse.clone(),
        pack.properties(&[(10, movement), (13, guid(22))]),
        pulse.clone(),
        pack.properties(&[(13, guid(0))]),
        pulse,
    ]
    .concat();
    let frame = Frame::new(1.)
        .schema(&schema(2_610_275_172))
        .bunch(state.open(spawn(5), &state.properties(&[(198, guid(22))])))
        .bunch(pc.open(spawn(9), &pc.properties(&[(14, guid(20))])))
        .bunch(pack.open(spawn(13), &block))
        .encode();
    let mut input = Replay::new(build);
    input.data(0, 1000, &frame);
    let pulses = read_spotting(&input.finish()).unwrap().value.pulses;
    assert_eq!(pulses.len(), 3);
    assert_eq!(pulses[0].location, Some([45., -26., 70.]));
    assert_eq!(pulses[1].location, Some([1.25, -2.5, 7.75]));
    assert_eq!(pulses[0].owner_player, None);
    assert_eq!(pulses[1].owner_player, Some(20));
    assert_eq!(pulses[2].owner_player, None);
}

#[test]
fn ambiguous_round_boundaries_are_refused() {
    let mut replay = Replay::new(Build::V1311);
    replay
        .event(&EventKind::RoundStarted(0).at(1000))
        .event(&EventKind::RoundStarted(1).at(1000));
    assert!(matches!(
        read_spotting(&replay.finish()),
        Err(vrf_engine::ReadError::Consumer(
            vrf_game::spotting::SpottingError::Round
        ))
    ));
}

#[test]
fn same_clock_earlier_packets_supply_positions_without_carrying_them_forward() {
    use vrf_testkit::movement::{self, Move, Update};
    let build = Build::V1311;
    let pack = Actor::new(build, 4, 24);
    let controller = Actor::new(build, 6, 28);
    let mut schema = schema(2_610_275_172);
    let extra = movement::schema(9, 21);
    schema.guids.extend(extra.guids);
    schema.groups.extend(extra.groups);
    let pulse = pack.calls(17, &[(0, layout(&[(0, vec![true])]))]);
    let update = Update::new(24, [Move::new(33, [9., 8., 7.], 0)]);
    let moves = movement::rpc(1, &[(0, update)], None);
    let first = Frame::new(1.)
        .schema(&schema)
        .bunch(pack.open(spawn(13), &pack.properties(&[(13, guid(0))])))
        .bunch(pack.update(pulse.clone()))
        .encode();
    let second = Frame::new(2.)
        .bunch(movement::opening(controller, 21, moves))
        .bunch(pack.update(pulse.clone()))
        .encode();
    let third = Frame::new(3.).bunch(pack.update(pulse)).encode();
    let mut input = Replay::new(build);
    input.data(0, 3000, &[first, second, third].concat());
    let pulses = read_spotting(&input.finish()).unwrap().value.pulses;
    assert_eq!(pulses.len(), 3);
    assert_eq!(pulses[0].location, Some([45., -26., 70.]));
    assert_eq!(pulses[1].location, Some([9., 8., 7.]));
    assert_eq!(pulses[2].location, None);
}
