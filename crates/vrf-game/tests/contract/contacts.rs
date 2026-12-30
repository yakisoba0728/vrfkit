#![forbid(unsafe_code)]

//! Contact and damage projections consume the same borrowed packet API as
//! production. Split synthetic commands across packets only at RPC boundaries.
use super::support::*;
use vrf_decode::{
    DecodedValue, FieldType, RotatorQuantization as Rotation, VectorQuantization as Location,
    decode_field,
};
use vrf_engine::{ReplayEvent, ReplayRecords, Route};
use vrf_game::{
    abilities::contacts::{BoltIssue, Field, History, Issue, Status},
    review::{self, Builder, Selection},
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{dense, float, guid, uint},
    schema::{Group, Guid, Snapshot},
};

const ARROW: &str = "/Game/Characters/Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt.Projectile_Hunter_Q_RevealBolt_C";
const BOW: &str = "/Game/Characters/Hunter/S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature.Ability_Hunter_Q_RevealBolt_Signature_C";
const SPEED: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const PC: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";
const EFFECT: &str = "/Script/ShooterGame.ReplayEffectComponent";
const SHOT: &str = "ReplayPlayOneShotEffectAtLocation";
const BEACON: &str = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C";
const TRIGGER: &str = "MulticastTriggerExplodeIndicator";
const STOP: &str = "MulticastStopProjectile";
const LIMIT: &str = "MulticastOnMaximumRangeReached";

const ARGS: [(u32, &str, u32); 7] = [
    (0, "EffectContainer", 2_464_220_081),
    (1, "WaitOnReplicationActor", 320_507_500),
    (10, "ObjectValues", 2_603_685_570),
    (22, "248", 598_402_184),
    (23, "249", 2_526_428_638),
    (24, "AllianceFilter", 2_270_825_073),
    (25, "StartMovementTime", 2_613_419_017),
];

fn declarations() -> Snapshot {
    let mut args = Group::new(1, format!("{EFFECT}:{SHOT}"), 26)
        .field(11, "58", 1_012_937_640)
        .field(12, "100", 2_873_024_973);
    for (h, name, crc) in ARGS {
        args = args.field(h, name, crc);
    }
    let mut snap = Snapshot {
        guids: vec![
            Guid::new(4, 2, "ReplayEffect"),
            Guid::new(6, 130, "FiniteSpeedMovement"),
            Guid::new(8, 130, "FiniteSpeedMovement"),
            Guid::new(10, 130, "GrenadeExplodeIndicator_Bounce"),
            Guid::new(12, 130, "GrenadeExplodeIndicator_Destroy"),
        ],
        groups: vec![
            args,
            Group::cache(2, EFFECT, 2).field(1, SHOT, 4_190_414_042),
            Group::new(3, "NetworkGameplayTagNodeIndex", 151).field(150, "FXC.EffectContext", 0),
            Group::new(4, ARROW, 16)
                .field(11, "Owner", 1_022_089_157)
                .field(10, "ReplicatedMovement", 2_749_104_612)
                .field(15, "TrailPosition", 3_110_715_024),
            Group::new(5, SPEED, 8).field(7, "NumCollisions", 4_158_096_383),
            Group::cache(6, ARROW, 4).field(3, STOP, 3_372_807_587),
            Group::cache(7, SPEED, 1).field(0, LIMIT, 2_432_062_835),
            Group::cache(8, BEACON, 1).field(0, TRIGGER, 370_073_493),
            Group::new(9, format!("{BEACON}:{TRIGGER}"), 1).field(
                0,
                "IndicatorLocation",
                2_537_364_069,
            ),
        ],
    };
    for (id, role) in [(301, "Ricochet"), (305, "Hit")] {
        let name = format!("FXC_Hunter_Q_SonarBolt{role}");
        snap.guids.push(Guid::new(
            id + 2,
            0,
            format!("/Game/Characters/Hunter/S0/Ability_Q/{name}"),
        ));
        snap.guids.push(Guid::new(id, id + 2, format!("{name}_C")));
    }
    snap
}

fn bits(mut row: FieldRecord, buf: BitBuf) -> FieldRecord {
    let (raw, width) = buf.finish();
    row.bit_count = width;
    row.raw_bits = Some(raw.into());
    row
}
fn vector(x: f64) -> BitBuf {
    let mut buf = BitBuf::new();
    buf.f64(x).f64(-45.).f64(6.);
    buf
}
fn cue(id: u32) -> Vec<FieldRecord> {
    let raw = [
        guid(id),
        guid(0),
        dense(&[vec![(11, guid(150)), (12, guid(130))]]),
        vector(4.),
        uint(0, 3),
        uint(3, 3),
        float(1.25),
    ];
    ARGS.into_iter()
        .zip(raw)
        .map(|((_, name, crc), v)| {
            let mut f = field(
                2,
                &format!("{EFFECT}_ClassNetCache"),
                1,
                &format!("{SHOT}.{name}"),
                crc,
            );
            f.object_net_guid = Some(4);
            bits(f, v)
        })
        .collect()
}
fn counter(component: u32, value: i32) -> FieldRecord {
    let mut row = int(field(130, SPEED, 7, "NumCollisions", 4_158_096_383), value);
    row.object_net_guid = Some(component);
    row
}
fn trail(x: f64) -> FieldRecord {
    bits(
        field(130, ARROW, 15, "TrailPosition", 3_110_715_024),
        vector(x),
    )
}
fn indicator(id: u32, x: f64) -> FieldRecord {
    let mut f = field(
        130,
        &format!("{BEACON}_ClassNetCache"),
        0,
        &format!("{TRIGGER}.IndicatorLocation"),
        2_537_364_069,
    );
    f.object_net_guid = Some(id);
    bits(f, vector(x))
}
fn marker(group: &str, h: u32, name: &str, object: Option<u32>) -> FieldRecord {
    let mut f = field(130, &format!("{group}_ClassNetCache"), h, name, 0);
    f.object_net_guid = object;
    f.compatible_checksum = None;
    f.raw_bits = None;
    f
}
fn moving() -> FieldRecord {
    let mut raw = uint(0, 4);
    raw.quantized_vector([1, 2, 3], true)
        .rotator([None; 3], 8)
        .quantized_vector([5, 6, 7], true);
    let mut f = bits(
        field(130, ARROW, 10, "ReplicatedMovement", 2_749_104_612),
        raw,
    );
    let ty = FieldType::RepMovement {
        rotation: Rotation::ByteComponents,
        location: Location::RoundWholeNumber,
    };
    let DecodedValue::Str(text) =
        decode_field(ty, f.raw_bits.as_deref().unwrap(), f.bit_count).unwrap()
    else {
        unreachable!()
    };
    f.value = FieldValue::Str(text);
    f
}

#[derive(Default)]
struct Packet {
    actors: Vec<ActorRecord>,
    fields: Vec<FieldRecord>,
}
fn rows(fields: Vec<FieldRecord>) -> Packet {
    Packet {
        fields,
        ..Packet::default()
    }
}
fn query(mut packets: Vec<Packet>) -> History {
    let registry = schema(&declarations());
    let mut b = Builder::new(Selection {
        contacts: true,
        ..Selection::default()
    });
    let mut replay = summary(b.requirements().routes());
    b.observe(&ReplayEvent::Metadata(&replay.metadata)).unwrap();
    for packet in &mut packets {
        for op in &mut packet.actors {
            op.packet_id = replay.packets;
        }
        for f in &mut packet.fields {
            f.packet_id = replay.packets;
        }
        b.observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            actors: &packet.actors,
            fields: &packet.fields,
            ..Default::default()
        }))
        .unwrap();
        count(&mut replay, &packet.fields, &packet.actors, &[]);
    }
    b.finish(&replay).unwrap().contacts.unwrap()
}
fn start(fields: Vec<FieldRecord>) -> Packet {
    Packet {
        actors: vec![open(130, ARROW), open(200, BOW), open(2, PC)],
        fields,
    }
}
fn chain() -> Vec<Packet> {
    let mut closing = open(130, ARROW);
    closing.event = "close";
    vec![
        start(vec![
            reference(field(130, ARROW, 11, "Owner", 1_022_089_157), 200),
            trail(0.),
        ]),
        rows(cue(301)),
        rows(vec![indicator(10, 1.)]),
        rows(cue(305)),
        rows(vec![marker(ARROW, 3, STOP, None)]),
        rows(vec![indicator(10, 9.)]),
        rows(vec![moving(), trail(4.), counter(6, 2)]),
        Packet {
            actors: vec![closing],
            fields: vec![indicator(12, 9.)],
        },
    ]
}

#[test]
fn coalesced_counter_and_ordered_terminal_are_both_required() {
    let h = query(chain());
    assert!(h.refused.is_empty(), "{:?}", h.refused);
    let bolt = h.bolt(130).unwrap();
    let r = h.ricochets().next().unwrap();
    assert_eq!(r.counter.count, 2);
    assert_eq!(r.cue.location, r.trail.location);
    assert_ne!(r.indicator.location, r.trail.location);
    assert_eq!(r.movement.velocity, [5., 6., 7.]);
    assert!(r.indicator.at.precedes(bolt.stop.at));
    assert!(
        bolt.stop
            .at
            .precedes(bolt.terminal.as_ref().unwrap().indicator.at)
    );

    for (fault, expected) in [
        BoltIssue::CounterTotal,
        BoltIssue::PacketOrder,
        BoltIssue::Trail,
        BoltIssue::Rival,
    ]
    .into_iter()
    .enumerate()
    {
        let mut p = chain();
        match fault {
            0 => p[6].fields[2] = counter(6, 1),
            1 => {
                let mut same = p.remove(5);
                p[4].fields.append(&mut same.fields);
            }
            2 => p[6].fields[1] = trail(-4.),
            _ => p[1].fields[5].bit_count = 2,
        }
        let h = query(p);
        assert!(h.bolts.is_empty());
        let part = &h.partial_bolts[0];
        assert_eq!(part.issue, expected);
        if expected == BoltIssue::CounterTotal {
            assert!(part.terminal.is_some());
            assert_eq!(part.ricochets.len(), 1);
        }
        if expected == BoltIssue::Trail {
            assert!(part.ricochets.is_empty());
            assert!(part.terminal.is_some());
        }
    }
}

#[test]
fn missing_hit_needs_a_separate_range_call_after_stop() {
    for explicit in [true, false] {
        let mut p = chain();
        p[3].fields.clear();
        p[5].fields.clear();
        p[6].fields[2] = counter(6, 1);
        if explicit {
            p[5].fields.push(marker(SPEED, 0, LIMIT, Some(6)));
        }
        let h = query(p);
        if explicit {
            let b = h.bolt(130).unwrap();
            assert!(b.maximum_range.is_some() && b.terminal.is_none());
        } else {
            assert_eq!(h.partial_bolts[0].issue, BoltIssue::MaximumRange);
            assert_eq!(h.partial_bolts[0].ricochets.len(), 1);
        }
    }
}

#[test]
fn same_tick_reference_before_open_is_distinct_from_a_live_command() {
    for time in [500, 501] {
        let mut later = open(130, ARROW);
        later.time_ms = time;
        let h = query(vec![
            Packet {
                actors: vec![open(2, PC)],
                fields: cue(301),
            },
            Packet {
                actors: vec![later],
                fields: vec![],
            },
        ]);
        assert_eq!(
            h.cues_for(130).next().map(|c| c.status),
            (time == 500).then_some(Status::Later)
        );
        assert_eq!(h.live_bounces().count(), 0);
        assert!(h.groups.is_empty());
    }
}
#[test]
fn counter_resets_refusals_and_changed_components_are_independent() {
    let mut bad = counter(8, 2);
    bad.bit_count -= 1;
    let h = query(vec![start(vec![
        counter(6, 1),
        counter(6, 3),
        counter(6, 2),
        counter(8, 1),
        bad,
        counter(8, 1),
    ])]);
    let changes: Vec<_> = h
        .collisions
        .iter()
        .map(|n| (n.delta(), n.initial))
        .collect();
    assert_eq!(
        changes,
        [
            (None, true),
            (Some(2), false),
            (None, false),
            (None, false),
            (None, false)
        ]
    );
    assert!(
        h.refused
            .iter()
            .any(|r| r.field == Field::Counter && r.issue == Issue::Window)
    );
    let h = query(vec![start(cue(301)), rows(vec![counter(6, 1)])]);
    let g = &h.groups[0];
    assert!(!g.unit() && g.unit_from_zero());
    let mut invalid = cue(301);
    invalid[2].value = FieldValue::Str("[]".into());
    let h = query(vec![
        start([cue(301), invalid].concat()),
        rows(vec![counter(6, 1)]),
    ]);
    assert!(h.groups[0].contested && !h.groups[0].unit_from_zero());
}

#[test]
fn damage_does_not_require_roster_or_projectile_capture() {
    let options = Selection {
        ability_damage: true,
        ..Selection::default()
    };
    assert_eq!(
        options.wire_routes(),
        [Route::DamageBase, Route::DamagePoint]
    );
    assert!(!options.requires_match());
    let h = review::read(&vrf_testkit::replay_preamble(), options)
        .unwrap()
        .value;
    assert!(h.game.is_none() && h.contacts.is_none() && h.combat.is_none());
    assert!(h.ability_damage.unwrap().unwrap().hits.is_empty());
    let all = Selection::all();
    assert_eq!(all.wire_routes().len(), 15);
    assert_eq!(all.options().routes().len(), 15);
}
