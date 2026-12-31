#![forbid(unsafe_code)]

use super::Bytes;
use vrf_testkit::actor::{Actor, Spawn, Target};
use vrf_testkit::checksum::crc32;
use vrf_testkit::doors::{self, Site};
use vrf_testkit::frame::Frame;
use vrf_testkit::movement::{self, Move, Update, Variant, Vector};
use vrf_testkit::replay::{effect_stop, melee_hit, melee_rpc, reliable_packet, replay_data};
use vrf_testkit::replication::{calls, guid, layout};
use vrf_testkit::schema::{Group, Name};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Info, chunk, effects, gameplay_effects, life_change, pack, replay_info,
};

/// The synthetic MOVES packet in the frozen resilience suite has two moves,
/// a sparse update at slot four and enough empty calls to align to 64 bits.
fn reference_movement() -> (Actor, BitBuf) {
    let moves = [0u8, 1].map(|i| {
        let mut m = Move::new(500 + u32::from(i), [1. + f32::from(i), -2., 3.], 16384);
        m.pitch = 8192;
        m.optional = (i == 1).then_some(7);
        m.flag48 = i == 0;
        m.rotation_input = [32768, 65535 - u16::from(i), 32768];
        m.unused = 1 + 2 * i;
        m.multiplier = 16 + 2 * i;
        m.variant = Variant::Velocity {
            flag: i == 1,
            value: Vector::Float([4., 5., 6.]),
        };
        m
    });
    let args = movement::rpc(8, &[(4, Update::new(54, moves))], None);
    let mut plain = calls(1, &[(0, args)]);
    assert_eq!(plain.len(), 914);
    align_with_empty_calls(&mut plain);
    let actor = Actor::new(Build::V1210, 2, 3);
    let block = actor.block(Target::Actor, false, &plain);
    (actor, block)
}

fn align_with_empty_calls(plain: &mut BitBuf) {
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 2).int_packed(0);
    }
}

#[test]
fn reproduces_the_reference_movement_packet() {
    let (actor, block) = reference_movement();
    let packet = actor.open(None, &block).packet();
    assert_eq!((packet.len(), crc32(&packet)), (193, 0xf891_a587));
}

/// Checksums of the two synthetic chunks in the ab13d81f SDK test fixture.
/// This covers distinct fragment sizes, idle packets, repeated movement,
/// and a roster from a different frame and channel.
#[test]
fn fragmented_movement_and_late_roster_match_the_sdk_wire() {
    let (actor, block) = reference_movement();
    let open = actor.open(None, &block).payload;
    let declarations = movement::controller_schema(7, 3, "/Script/Test.ReaderMovement", 1);
    let mut first = Frame::new(1.25);
    first.schema(&declarations);
    let mut parts = open.split_at(8);
    first
        .packet(reliable_packet(2, parts.0, true, Some((true, false))))
        .packet([1]);
    parts = parts.1.split_at(8);
    first
        .packet(reliable_packet(2, parts.0, false, Some((false, false))))
        .packet([1])
        .packet([1]);
    first
        .packet(reliable_packet(2, parts.1, false, Some((false, true))))
        .bunch(actor.update(block));

    let mut roster = movement::player_schema(9, 5);
    roster
        .groups
        .push(Group::cache(10, movement::PLAYER_STATE, 1).field(0, "Empty", 0));
    let mut subject = BitBuf::new();
    subject.fstring(&[8, 4, 4, 4, 12].map(|n| "f".repeat(n)).join("-"));
    let mut fields = layout(&[(23, subject), (198, guid(54))]);
    align_with_empty_calls(&mut fields);
    let player = Actor::new(actor.build, 4, 12);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let mut second = Frame::new(1.5);
    second
        .schema(&roster)
        .bunch(player.open(Some(spawn), &player.block(Target::Actor, true, &fields)));
    for (frame, expected) in [(first, (904, 0xa207_47ae)), (second, (483, 0xbbad_7140))] {
        let body = frame.encode();
        let bytes = chunk(1, &replay_data(&body, body.len()));
        assert_eq!((bytes.len(), crc32(&bytes)), expected);
    }
}

#[test]
fn movement_wraps_the_marker_and_records_absolute_input_end_and_padding() {
    let mut pose = Move::new(5, [0.; 3], 0);
    pose.position = Vector::Packed {
        components: [-1, 0, 0],
        scaled: true,
    };
    pose.variant = Variant::Angles {
        external: false,
        word: 13,
    };
    let mut update = Update::new(40, [pose; 8]);
    update.input = vec![true, false, true];
    let component = update.component();
    let packed = pack(&component);
    let mut r = Bytes(&packed);
    let bytes = r.blob();
    let padding = r.byte() as usize;
    r.done();
    let bits = vrf_testkit::unpack(bytes);
    let logical = &bits[..bits.len() - padding];
    assert_eq!(bytes[0], 0x52);
    let move_bits = 3 + 25 + 48 + 8 + 7 + 3 + 1 + 33 + 33 + 1;
    for i in 0..8 {
        let start = 8 + i * move_bits;
        assert_eq!(pack(&logical[start..start + 3]), [(i % 7 + 1) as u8]);
    }
    let end = 8 + 8 * move_bits;
    assert_eq!(logical[end..end + 3], [false; 3]);
    let mut tail = &logical[end + 3..];
    assert_eq!(
        pack(&tail[..16]),
        ((logical.len() - 8) as u16).to_le_bytes()
    );
    tail = &tail[16..];
    assert_eq!(pack(&tail[..8]), [0xa3]);
    assert_eq!(tail[8..11], update.input);
    assert_eq!(pack(&tail[11..]), [0xa4]);
    assert!(bits[logical.len()..].iter().all(|&b| !b));
}

#[test]
fn late_roster_viewer_fixture_is_deterministic_and_build_specific() {
    let build = Build::V1311;
    let data = movement::viewer_replay(build);
    assert_eq!((data.len(), crc32(&data)), (1353, 0xc1bb_7e26));
    assert_eq!(data, movement::viewer_replay(build));
    assert_ne!(data, movement::viewer_replay(Build::VChina1311));
    let mut replay = Bytes(&data[replay_info(&Info::default()).len()..]);
    replay.chunk(0);
    let mut event = replay.chunk(3);
    event.text();
    assert_eq!(event.text(), "roundStarted");
    let mut body = replay.chunk(1);
    assert_eq!((body.word(), body.word()), (1250, 1500));
    let n = body.word();
    assert_eq!(body.word(), n);
    assert_eq!(body.0.len(), n as usize);
    replay.done();
}

#[test]
fn four_sites_have_exact_disjoint_property_and_function_tables() {
    for site in [Site::Bind, Site::Breeze, Site::Fracture, Site::Ascent] {
        let schema = site.schema(1, 3);
        assert_eq!(schema.guids[0].id, 3);
        let props = &schema.groups[0];
        let functions = &schema.groups[1];
        assert_eq!(props.path, site.class());
        assert_eq!(functions.path, format!("{}_ClassNetCache", site.class()));
        assert_eq!(props.fields.len(), 2);
        let (begin, empty) = site.round_begin();
        assert!(empty.is_empty());
        if site == Site::Ascent {
            assert_eq!(
                site.class(),
                "/Game/Interactable/RespawningDestructible.RespawningDestructible_C"
            );
            assert_eq!((props.slots, functions.slots, begin), (17, 2, 1));
            assert_eq!(props.fields[&1].name, Name::text("bHidden"));
            assert_eq!(props.fields[&15].name, Name::text("IsAlive"));
            assert_eq!(functions.fields[&0].name, Name::text("OnDie"));
            assert_eq!(functions.fields[&1].name, Name::text("RoundBeginBroadcast"));
            assert_eq!(schema.groups[2].path, format!("{}:OnDie", site.class()));
            assert_eq!(schema.groups[2].fields[&0].checksum, 60_302_591);
            assert_eq!(
                doors::window_fields(false, false),
                vec![(1, vec![false]), (15, vec![false])]
            );
            assert_eq!(
                doors::on_die(54),
                (0, layout(&[(0, vrf_testkit::unpack(&[108]))]))
            );
        } else {
            assert_eq!(
                site.class(),
                "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C"
            );
            assert_eq!((props.slots, functions.slots, begin), (22, 1, 0));
            assert!(!props.fields.contains_key(&16));
            assert_eq!(props.fields[&17].name, Name::text("DoorState"));
            assert_eq!(props.fields[&18].name, Name::text("Transition"));
            assert_eq!(functions.fields[&0].name, Name::text("MulticastRoundBegin"));
            assert_eq!(
                doors::timed_fields(7, 3),
                vec![(17, vec![true; 3]), (18, vec![true; 2])]
            );
        }
        let placed = site.placed_schema(1, 3);
        assert_eq!(placed.groups, schema.groups);
        let chain: Vec<_> = placed.guids.iter().map(|g| (g.id, g.outer)).collect();
        assert_eq!(chain, [(3, 0), (5, 3), (7, 5), (9, 7)]);
        let wire = site.replay();
        let mut chunks = Bytes(&wire[replay_info(&Info::default()).len()..]);
        let header = chunks.chunk(0);
        let branch = Build::V1311.branch().as_bytes();
        assert!(header.0.windows(branch.len()).any(|w| w == branch));
        let mut frame = chunks.chunk(1);
        frame.take(16 + 8);
        assert_eq!(frame.packed(), if site == Site::Ascent { 8 } else { 5 });
        chunks.done();
    }
}

#[test]
#[should_panic]
fn invalid_transition_cannot_truncate_to_a_valid_two_bit_value() {
    doors::timed_fields(0, 4);
}

#[test]
fn effect_and_life_change_helpers_retain_explicit_zero_values() {
    let ordered = effects::active(false, true);
    let swapped = effects::active(true, true);
    assert_eq!(ordered[0].1, swapped[1].1);
    assert_eq!(ordered[1].1, swapped[0].1);
    assert_eq!(ordered[2..], swapped[2..]);
    assert_eq!(ordered[2].1, [false]);
    assert_eq!(effect_stop(true, false, None, None).len(), 444);
    let hit = melee_hit(0, None);
    assert_eq!(
        melee_rpc(&hit, Some(false)),
        layout(&[(0, hit), (1, vec![false])])
    );
    let fields = gameplay_effects::fields();
    let body = gameplay_effects::body(&fields);
    assert!(body.starts_with(&gameplay_effects::header()));
    assert_eq!(gameplay_effects::tail(36, &body), calls(37, &[(36, body)]));
    let mut life = BitBuf::new();
    life_change(&mut life, 12, 1, 300, 0., -0., false);
    let mut expected = vec![
        4, 28, 32, 89, 4, 30, 64, 0, 0, 0, 0, 32, 64, 0, 0, 0, 128, 34, 2,
    ];
    expected.extend([0, 0]);
    assert_eq!(life.finish(), (expected, 161));
}
