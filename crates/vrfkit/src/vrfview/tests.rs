use super::*;
use crate::{
    ActorRecord, FieldRecord, FieldValue, PacketSchema,
    gameplay::{
        PlayedRound, RosterBuilder, RoundStart, RoundTable,
        classes::Agent,
        tests::{batch, declaration, group, subject},
    },
    groups::ARES_INVENTORY,
};
use model::Round;
use serde_json::{json, to_value};
use vrf_schema::{NetGuidCache, NetworkGuid};

fn actor(id: u32, class: &str) -> ActorRecord {
    ActorRecord {
        actor_net_guid: id,
        event: "open",
        class_path: Some(class.into()),
        ..Default::default()
    }
}

fn summary() -> ReplaySummary {
    ReplayReader
        .read(&vrf_testkit::replay_preamble(), |_| Ok::<_, ()>(()))
        .unwrap()
}

#[test]
fn sampler_bounds_and_parser_errors_preserve_their_sources() {
    let o = Options::default();
    assert_eq!(o.sample_hz(), 12);
    for rate in [0, 1, 1000] {
        assert_eq!(o.with_sample_hz(rate).unwrap().sample_hz(), rate);
    }
    assert_eq!(
        o.with_sample_hz(1001).unwrap_err().to_string(),
        Error::Rate.to_string()
    );
    assert!(matches!(o.read(&[]), Err(ReadError::Replay(_))));
    assert!(matches!(
        o.read(&vrf_testkit::replay_preamble()),
        Err(ReadError::Consumer(Error::Roster))
    ));
}

#[test]
fn roster_joins_reconnections_and_withholds_a_contested_body() {
    let mut roster = RosterBuilder::default();
    roster
        .observe(&ReplayEvent::Records(ReplayRecords {
            fields: &[
                subject(8, "a"),
                subject(10, "b"),
                declaration(1, 8, 2),
                declaration(2, 8, 4),
                declaration(2, 10, 4),
                declaration(3, 8, 6),
                declaration(4, 10, 12),
            ],
            ..batch(&[], &[])
        }))
        .unwrap();
    let mut classes = Classes::default();
    let agent = Agent::Clay.character_class();
    classes.observe(&[
        actor(2, agent),
        actor(4, Agent::Rift.character_class()),
        actor(6, agent),
        actor(12, agent),
        actor(12, Agent::Rift.character_class()),
        actor(12, agent),
    ]);
    let mut d = Counters::new();
    let p = Players::new(
        &roster.finish().unwrap(),
        &scores::History::default(),
        &classes,
        &mut d,
    )
    .unwrap();
    assert_eq!(p.body(2), Some(1));
    assert_eq!(p.body(6), Some(1));
    assert_eq!(p.body(4), None);
    assert_eq!(p.body(12), Some(2));
    assert_eq!(p.rows[0].agent, Some("Clay"));
    assert_eq!(p.rows[1].agent, None);
    assert_eq!(d["ambiguousPawns"], 1);
    assert_eq!(d["unknownAgent"], 1);
}

#[test]
fn native_round_boundaries_win_and_missing_or_reversed_phases_are_not_filled() {
    let p = Players {
        bodies: BTreeMap::from([(2, 1)]),
        ..Default::default()
    };
    let mut table = RoundTable {
        played: vec![],
        starts: vec![],
        awarded: vec![],
        counts: Default::default(),
    };
    let mut out = Timeline::default();
    out.rounds(&table, u32::MAX, u32::MAX, &p).unwrap();
    assert_eq!(out.rounds[0].end, 1u64 << 32);
    let mut r = PlayedRound {
        open_ms: 2,
        declaration: Some(RoundStart {
            time_ms: 10,
            event_row_ordinal: 1,
            round_number: 0,
        }),
        buy_end_ms: Some(30),
        post_round_ms: Some(25),
        ..Default::default()
    };
    r.spike.plant_ms = Some(31);
    r.spike.planter_guid = Some(2);
    r.spike.location = Some([1., 2., f64::INFINITY]);
    table.played = vec![
        r,
        PlayedRound {
            open_ms: 40,
            buy_end_ms: Some(50),
            ..Default::default()
        },
    ];
    let mut out = Timeline::default();
    out.rounds(&table, 0, 49, &p).unwrap();
    assert_eq!(out.diagnostics["invalidPhaseOrder"], 2);
    assert_eq!(
        to_value(&out.rounds).unwrap(),
        json!([
            {"number":1,"sourceNumber":0,"start":10,"live":30,"end":40},
            {"number":2,"start":40,"end":49}
        ])
    );
    assert_eq!(
        to_value(&out.events).unwrap(),
        json!([{"kind":"plant","t":31,"p":1}])
    );
    table.played[1].open_ms = 10;
    assert!(matches!(
        Timeline::default().rounds(&table, 0, 45, &p),
        Err(Error::Rounds)
    ));
}

#[test]
fn equal_times_use_physical_order_and_untrusted_metadata_is_absent() {
    let mut r = summary();
    r.metadata.header.level_names_and_times = vec![("/Game/Maps/Jam/Jam?private".into(), 0)];
    r.metadata.header.replay_version.branch = "++Ares-Core+release-13.11-private".into();
    let mut out = Timeline::default();
    out.state(9, 1, 1, Change::Hp(1.));
    out.state(8, 6, 1, Change::ArmorType(None));
    out.state(8, 6, 1, Change::Armor(None));
    out.state(8, 5, 1, Change::Armor(Some(0.)));
    let bundle = out.finish(vec![], vec![], &r, 0);
    assert_eq!(bundle.counts()["armor"], 1);
    let doc = to_value(&bundle).unwrap();
    assert_eq!(
        doc["states"],
        json!([
            {"t":8,"p":1,"armor":0.0},{"t":8,"p":1,"armorType":null},
            {"t":8,"p":1,"armor":null},{"t":9,"p":1,"hp":1.0}
        ])
    );
    assert_eq!(doc["map"], json!({"name":"Unknown map"}));
    assert!(doc["provenance"]["build"].is_null());
    assert!(!doc.to_string().contains("private"));
    r.metadata
        .header
        .level_names_and_times
        .push(("/Game/Maps/Jam/Jam".into(), 1));
    let bundle = Timeline::default().finish(vec![], vec![], &r, 0);
    assert_eq!(to_value(&bundle).unwrap()["map"]["name"], "Jam");
    assert!(bundle.write_json(&mut [0u8; 3][..]).unwrap_err().is_io());
}

#[test]
fn timers_require_exact_declared_finite_nonnegative_doubles() {
    let path = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
    let mut cache = NetGuidCache::new();
    group(
        &mut cache,
        1,
        path,
        &[
            (15, "TimeRemainingToExplode", 513_457_490),
            (20, "DefuseProgress", 195_753_536),
        ],
    );
    let mut out = Timeline::default();
    for (i, (value, over)) in [
        (2.25, 2.25),
        (f64::NAN, f64::NAN),
        (f64::INFINITY, f64::INFINITY),
        (-1., -1.),
        (3., 4.),
        (0., 0.),
    ]
    .into_iter()
    .enumerate()
    {
        let handle = if i == 5 { 20 } else { 15 };
        let (name, crc) = PacketSchema(&cache).field(path, handle).unwrap();
        let r = FieldRecord {
            handle,
            group_path: path.into(),
            field_name: Some(name.into()),
            compatible_checksum: Some(crc),
            raw_bits: Some(value.to_le_bytes().to_vec().into()),
            bit_count: 64,
            value: FieldValue::F64(over),
            ..declaration(1, 2, 4)
        };
        out.observe(PacketSchema(&cache), &r, i as u64, &mut vec![]);
    }
    assert_eq!(out.diagnostics["invalidTimer"], 4);
    assert_eq!(
        to_value(&out.events).unwrap(),
        json!([
            {"t":999,"kind":"fuse","seconds":2.25},{"t":999,"kind":"progress","seconds":0.0}
        ])
    );
}

#[test]
fn buy_end_requires_three_distinct_bindings_and_three_observed_items() {
    const SLOT: &str = "/Script/ShooterGame.ItemSlot";
    let mut cache = NetGuidCache::new();
    cache
        .set_net_guid_path(10, "InventoryComponent", Some(NetworkGuid(2)))
        .unwrap();
    group(
        &mut cache,
        1,
        ARES_INVENTORY,
        &[
            (2, "ItemSlots", 3_092_365_079),
            (3, "ItemSlots", 15_587_442),
            (13, "ItemSlots", 1_867_528_214),
            (30, "CurrentEquippable", 1_729_235_497),
        ],
    );
    group(&mut cache, 2, SLOT, &[(0, "Contents", 914_122_246)]);
    let mut classes = Classes::default();
    classes.observe(&[
        actor(
            22,
            "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C",
        ),
        actor(24, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"),
    ]);
    let p = Players {
        bodies: BTreeMap::from([(2, 1)]),
        ..Default::default()
    };
    let mut gear = Gear::default();
    let mut ordinal = 0;
    let mut set = |time_ms, object, handle, id, bad| {
        let path = if handle == 0 { SLOT } else { ARES_INVENTORY };
        let (name, crc) = PacketSchema(&cache).field(path, handle).unwrap();
        let r = FieldRecord {
            time_ms,
            object_net_guid: Some(object),
            group_path: path.into(),
            handle,
            field_name: Some(name.into()),
            compatible_checksum: Some(crc + u32::from(bad)),
            ..declaration(1, 2, id)
        };
        gear.observe(PacketSchema(&cache), &r, ordinal);
        ordinal += 1;
    };
    set(1, 10, 2, 12, false);
    set(1, 10, 3, 14, false);
    set(1, 10, 13, 16, false);
    set(2, 14, 0, 22, false);
    set(2, 16, 0, 24, false);
    set(3, 12, 0, 0, false);
    set(4, 10, 2, 14, false);
    set(5, 10, 2, 12, false);
    set(5, 12, 0, 0, true);
    set(6, 12, 0, 22, false);
    set(7, 12, 0, 0, false);
    set(7, 16, 0, 0, false);
    set(7, 10, 30, 22, false);
    set(8, 10, 30, 0, false);
    let mut out = Timeline::default();
    for t in 2..=7 {
        out.rounds.push(Round {
            live: Some(t),
            ..Default::default()
        })
    }
    gear.finish(&p, &classes, &mut out);
    for i in [0, 2, 3, 4] {
        assert!(out.rounds[i].loadouts.is_empty());
    }
    assert_eq!(
        to_value(&out.rounds[1].loadouts).unwrap(),
        json!([
        {"p":1,"primary":null,"sidearm":"Classic","armorType":"Heavy"}])
    );
    assert_eq!(
        to_value(&out.rounds[5].loadouts).unwrap(),
        json!([
        {"p":1,"primary":null,"sidearm":"Classic","armorType":null}])
    );
    assert_eq!(out.diagnostics["invalidInventory"], 1);
    assert_eq!(
        to_value(&out.states).unwrap(),
        json!([
            {"t":2,"p":1,"armorType":"Heavy"},{"t":2,"p":1,"armor":null},
            {"t":7,"p":1,"armorType":null},{"t":7,"p":1,"armor":null},
            {"t":7,"p":1,"weapon":"Classic"},{"t":8,"p":1,"weapon":null}
        ])
    );
}

#[test]
fn blind_uses_the_affected_body_and_class_without_inferring_a_caster_or_end() {
    let h = blinds::tests::open_history();
    let mut out = Timeline::default();
    out.blinds(&Players::default(), &h);
    assert!(out.events.is_empty());
    assert_eq!(out.diagnostics["unassignedBlind"], 1);
    let players = Players {
        bodies: BTreeMap::from([(4, 2), (8, 1)]),
        ..Default::default()
    };
    let mut out = Timeline::default();
    out.blinds(&players, &h);
    assert_eq!(out.diagnostics["openBlind"], 1);
    assert_eq!(
        to_value(&out.events).unwrap(),
        json!([{"kind":"blind","t":10,"target":2,"effectAgent":"Breach"}])
    );
    let bundle = out.finish(vec![], vec![], &summary(), 12);
    assert_eq!(bundle.counts()["blind"], 1);
    assert_eq!(bundle.layers()["blind"], "partial");
}

#[test]
fn shots_publish_one_direction_and_only_observed_labels_and_tags() {
    let h = firing::tests::history();
    let mut players = Players {
        bodies: BTreeMap::from([(16, 1)]),
        states: BTreeMap::from([(14, 2)]),
        ..Default::default()
    };
    let mut out = Timeline::default();
    out.firing(&players, &h);
    assert!(out.events.is_empty());
    assert_eq!(out.diagnostics["unresolvedShooter"], 1);
    assert_eq!(
        out.finish(vec![], vec![], &summary(), 12).layers()["shot"],
        "partial"
    );
    players.states.insert(14, 1);
    let mut out = Timeline::default();
    out.firing(&players, &h);
    assert_eq!(out.diagnostics["projectiles"], 1);
    assert_eq!(
        to_value(&out.events).unwrap(),
        json!([
            {"kind":"shot","t":1,"p":1,"weapon":"Vandal","ammo":2,"at":[0.,0.,0.],"vector":[1.,0.,0.]}
        ])
    );
    let bundle = out.finish(vec![], vec![], &summary(), 12);
    assert_eq!(bundle.counts()["shot"], 1);
    assert_eq!(bundle.layers()["shot"], "present");
}
