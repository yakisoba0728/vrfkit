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
use model::{Change, Round};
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
    let mut table = RoundTable::default();
    let mut out = Timeline::default();
    out.rounds(&table, u32::MAX, u64::from(u32::MAX), &p)
        .unwrap();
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
fn a_started_surrender_has_score_credit_and_no_played_result() {
    use gameplay::{AresRoundOutcome, AresTeamRole, RecordProvenance, RoundWin};
    let mut table = RoundTable::default();
    for (i, result) in [AresRoundOutcome::Defuse, AresRoundOutcome::Surrendered]
        .into_iter()
        .enumerate()
    {
        let t = (i as u32 + 1) * 10;
        let win = RoundWin {
            round_number: i as u32,
            source: RecordProvenance {
                time_ms: t + 1,
                packet_id: 1,
                channel_index: 2,
                actor_net_guid: 4,
                object_net_guid: None,
            },
            previous_sources: Vec::new(),
            winning_team: Team::Blue,
            winning_role: AresTeamRole::Defender,
            result,
            winning_team_mode: None,
            teams: Vec::new(),
            eliminated_teams: None,
        };
        if result == AresRoundOutcome::Surrendered {
            table.awarded.push(RoundWin {
                round_number: 2,
                ..win.clone()
            });
        }
        table.played.push(PlayedRound {
            open_ms: t,
            win: Some(win),
            ..Default::default()
        });
    }
    let mut out = Timeline::default();
    out.rounds(&table, 0, 30, &Players::default()).unwrap();
    assert_eq!(out.diagnostics["unplayedAwards"], 1);
    assert_eq!(
        to_value(out.rounds).unwrap(),
        json!([
            {"number":1,"start":10,"end":20,"winner":"Blue","attack":"Red","result":"defuse","scoreAward":false,"hasPlayedResult":true},
            {"number":2,"start":20,"end":30,"winner":"Blue","attack":"Red","result":"surrendered","scoreAward":true,"hasPlayedResult":false}
        ])
    );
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
    assert_eq!(doc["provenance"]["projection"], "native");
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
fn progress_sections_separate_reset_half_completion_and_invalid_readings() {
    let path = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
    let name = "CurrentDefuseSection";
    let crc = 899_085_191;
    let mut cache = NetGuidCache::new();
    group(&mut cache, 1, path, &[(22, name, crc)]);
    let mut out = Timeline::default();
    for (i, (n, v)) in [(1_i32, 1), (2, 2), (0, 0), (1, 0), (3, 3), (-1, -1)]
        .into_iter()
        .enumerate()
    {
        let mut row = FieldRecord {
            handle: 22,
            group_path: path.into(),
            field_name: Some(name.into()),
            compatible_checksum: Some(crc),
            raw_bits: Some(n.to_le_bytes().to_vec().into()),
            bit_count: 32,
            value: FieldValue::I64(v),
            ..declaration(1, 2, 4)
        };
        out.observe(PacketSchema(&cache), &row, i as u64, &mut vec![]);
        row.object_net_guid = Some(8);
        out.observe(PacketSchema(&cache), &row, i as u64, &mut vec![]);
        row.object_net_guid = None;
        row.compatible_checksum = Some(crc + 1);
        out.observe(PacketSchema(&cache), &row, i as u64, &mut vec![]);
    }
    assert_eq!(out.diagnostics["invalidDefuseSection"], 3);
    let rows = to_value(out.events).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 6);
    for (i, s) in [Some(1), Some(2), Some(0), None, None, None]
        .iter()
        .enumerate()
    {
        assert_eq!(rows[i], json!({"kind":"progress","t":999,"section":s}));
    }
}

#[test]
fn equipped_ability_uses_one_exact_slot_on_the_matching_agent() {
    let mut cache = NetGuidCache::new();
    cache
        .set_net_guid_path(10, "InventoryComponent", Some(NetworkGuid(2)))
        .unwrap();
    let slots = [
        (5, 2_867_073_273),
        (6, 926_099_520),
        (7, 2_408_533_797),
        (11, 3_311_005_853),
    ];
    let mut declared = slots.map(|(h, crc)| (h, "ItemSlots", crc)).to_vec();
    declared.push((21, "NewCurrentEquippable", 3_387_035_138));
    group(&mut cache, 1, ARES_INVENTORY, &declared);
    let slot = "/Script/ShooterGame.ItemSlot";
    group(&mut cache, 2, slot, &[(0, "Contents", 914_122_246)]);
    let players = Players {
        bodies: BTreeMap::from([(2, 1)]),
        ..Default::default()
    };
    for (h, _) in slots {
        for case in [
            "exact",
            "other agent",
            "two matches",
            "no item",
            "bad slot",
            "late item",
        ] {
            let mut gear = Gear::default();
            let mut classes = Classes::default();
            let agent = if case == "other agent" {
                Agent::Deadeye
            } else {
                Agent::Clay
            };
            classes.observe(&[
                actor(2,agent.character_class()),
                actor(8,"/Game/Characters/Clay/S0/Ability_4/Ability_Clay_4_ClusterGrenade.Ability_Clay_4_ClusterGrenade_C")
            ]);
            let mut set = |ordinal, handle, object, id| {
                let path = if handle == 0 { slot } else { ARES_INVENTORY };
                let schema = PacketSchema(&cache);
                let (name, crc) = schema.field(path, handle).unwrap();
                let row = FieldRecord {
                    handle,
                    object_net_guid: Some(object),
                    group_path: path.into(),
                    field_name: Some(name.into()),
                    compatible_checksum: Some(crc + u32::from(handle == h && case == "bad slot")),
                    ..declaration(1, 2, id)
                };
                gear.observe(schema, &row, ordinal, &classes);
            };
            set(0, h, 10, 12);
            if case == "two matches" {
                set(1, if h == 5 { 6 } else { 5 }, 10, 14);
                set(2, 0, 14, 8);
            }
            if case != "late item" {
                set(3, 0, 12, if case == "no item" { 0 } else { 8 });
            }
            set(4, 21, 10, 8);
            if case == "late item" {
                set(5, 0, 12, 8);
            }
            let mut out = Timeline::default();
            gear.finish(&players, &classes, &[], &mut out);
            let mut expected = json!({"t":999,"p":1,"weapon":"Paint Shells"});
            if case == "exact" {
                expected["equippedSlot"] = json!(h - 2);
            }
            assert_eq!(
                to_value(&out.states).unwrap(),
                json!([expected]),
                "{h} {case}"
            );
            let b = out.finish(vec![], vec![], &summary(), 0);
            assert_eq!(b.counts()["equippedSlot"], u64::from(case == "exact"));
            assert_eq!(b.counts()["weapon"], 1);
        }
    }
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
        gear.observe(PacketSchema(&cache), &r, ordinal, &classes);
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
    gear.finish(&p, &classes, &[], &mut out);
    out.states.sort_by_key(|s| (s.t, s.ordinal));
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
            {"t":7,"p":1,"armorType":null},{"t":7,"p":1,"armor":0.0},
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
            {"kind":"shot","t":1,"p":1,"weapon":"Vandal","ammo":2,"at":[0.,0.,0.],"vector":[1.,0.,0.],"projectileCount":1}
        ])
    );
    let bundle = out.finish(vec![], vec![], &summary(), 12);
    assert_eq!(bundle.counts()["shot"], 1);
    assert_eq!(bundle.layers()["shot"], "present");
}

#[test]
fn multi_projectile_shots_keep_slot_order_and_refused_calls_stay_visible() {
    let players = Players {
        bodies: BTreeMap::from([(16, 1)]),
        states: BTreeMap::from([(14, 1)]),
        ..Default::default()
    };
    for (case, diagnostic, status) in [
        ("missing", "unresolvedShooter", "partial"),
        ("refused", "refusedLocationPlay", "partial"),
        ("ammo100", "unmeasuredLocationProfile", "partial"),
        ("unsupported", "missingLocationPlays", "unavailable"),
        ("mixed", "unmeasuredLocationProfile", "partial"),
    ] {
        let history = firing::tests::recorded(case).unwrap();
        let mut out = Timeline::default();
        out.firing(&players, &history);
        assert_eq!(out.diagnostics[diagnostic], 1, "{case}");
        if case == "mixed" {
            assert_eq!(out.events.len(), 2);
            let events = to_value(&out.events).unwrap();
            assert!(events[0].get("extraVectors").is_none());
            assert_eq!(events[1]["projectileCount"], 2);
            assert_eq!(events[1]["vector"], json!([1., 0., 0.]));
            assert_eq!(events[1]["extraVectors"], json!([[0., -1., 0.]]));
            assert_eq!(out.diagnostics["projectiles"], 3);
        } else {
            assert!(out.events.is_empty());
        }
        let bundle = out.finish(vec![], vec![], &summary(), 12);
        assert_eq!(bundle.layers()["shot"], status);
    }
}

fn death(t: u32) -> gameplay::Death {
    let participant = |id| gameplay::DeathIdentity {
        pawn: gameplay::ActorReference { net_guid: id + 200 },
        status: gameplay::IdentityStatus::Resolved,
        player_state_net_guid: Some(id),
        actor_open_row: Some(0),
        actor_class: None,
        mapping_time_ms: Some(0),
        mapping_packet_id: Some(0),
        mapping_field_rows: vec![0].into(),
    };
    gameplay::Death {
        event_row_ordinal: 0,
        time_ms: t,
        killer: participant(2),
        victim: participant(4),
        round: gameplay::DeathRound::Resolved(RoundStart {
            time_ms: 100,
            event_row_ordinal: 0,
            round_number: 0,
        }),
        corroboration: gameplay::KillMatch::NoCandidate,
    }
}

fn lethal(t: u32) -> scores::Hit {
    let mut h = scores::example_hit(4, 5., 1, 0);
    h.position.source.time_ms = t;
    h.damage.equippable_used = 8;
    h
}

fn combat(hits: Vec<scores::Hit>, deaths: Vec<gameplay::Death>) -> Timeline {
    let p = Players {
        states: BTreeMap::from([(2, 1), (4, 2), (6, 3)]),
        bodies: BTreeMap::from([(202, 1), (204, 2), (302, 1), (304, 2)]),
        ..Default::default()
    };
    let mut classes = Classes::default();
    classes.observe(&[actor(
        8,
        "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C",
    )]);
    let mut out = Timeline::default();
    for start in [100, 500] {
        out.rounds.push(Round {
            start: start - 20,
            native_start: Some(start),
            end: u64::from(start) + 400,
            ..Default::default()
        });
    }
    out.combat(
        &p,
        &classes,
        &scores::History {
            hits,
            ..Default::default()
        },
        &gameplay::DeathLedger {
            kill_data_supported: true,
            kill_data_parents: 0,
            actor_wakes: 0,
            deaths,
            observations: vec![],
        },
    );
    out
}

#[test]
fn damage_region_beats_bone_names_and_a_linked_kill_gets_only_hit_flags() {
    use crate::wire::health::Point;
    for (code, region, head) in [
        (0, Some("normal"), Some(false)),
        (1, Some("head"), Some(true)),
        (2, Some("legs"), Some(false)),
        (5, None, None),
    ] {
        let mut h = lethal(240);
        let d = &mut h.damage;
        d.regional_damage = code;
        d.equippable_used_zoomed = code == 1;
        d.kill_credit_player_state = Some(6);
        let zero = d.damage_origin;
        d.point = Some(Point {
            damaged_component: 0,
            damaged_bone: Some(if code == 0 { "Head" } else { "Neck" }.into()),
            wall_penetration: true,
            falloff_multiplier: 1.,
            direction: zero,
            impact_location: zero,
            impact_normal: zero,
            impact_bone_relative_location: zero,
        });
        let out = combat(vec![h], vec![death(245)]);
        let [damage, kill] = out.events.as_slice() else {
            panic!()
        };
        assert_eq!(
            (damage.amount, damage.taken, damage.credit),
            (Some(8.), Some(5.), Some(3))
        );
        assert_eq!((kill.p, kill.credit, kill.taken), (Some(1), None, None));
        for e in [damage, kill] {
            assert_eq!(
                (e.hit_region, e.head, e.zoomed),
                (region, head, Some(code == 1))
            );
            assert_eq!(to_value(e).unwrap()["hitRegion"], json!(region));
        }
    }
    for (killed, credit) in [
        (true, None),
        (true, Some(0)),
        (true, Some(18)),
        (true, Some(2)),
        (false, Some(6)),
    ] {
        let mut h = lethal(210);
        h.damage.killed_target = killed;
        h.damage.kill_credit_player_state = credit;
        let out = combat(vec![h], vec![]);
        assert_eq!(out.events[0].credit, None);
    }
}

#[test]
fn a_roster_body_never_overrides_a_refused_death_identity() {
    use gameplay::IdentityStatus::*;
    for killer in [false, true] {
        for status in [
            NoPriorActorOpen,
            NoPriorPlayerState,
            NullPlayerState,
            EventTimeMappingBoundary,
            EventTimeLifecycleBoundary,
            ActorClosed,
            AmbiguousPlayerState,
            Resolved,
        ] {
            let mut d = death(250);
            let who = if killer { &mut d.killer } else { &mut d.victim };
            who.status = status;
            who.player_state_net_guid = None;
            let out = combat(vec![lethal(250)], vec![d]);
            let kill = &out.events[1];
            assert_eq!(kill.kind, "kill");
            assert_eq!(kill.p, (!killer).then_some(1));
            assert_eq!(kill.target, killer.then_some(2));
            assert_eq!(kill.weapon, None);
            assert_eq!(out.diagnostics["unmatchedKillDamage"], 1);
            let reason = if status == Resolved {
                "unresolvedDeathRoster"
            } else {
                status.as_str()
            };
            assert_eq!(out.diagnostics[reason], 1);
        }
    }
    for status in [ActorClosed, Resolved] {
        let mut d = death(250);
        d.victim.status = status;
        if status == Resolved {
            d.victim.player_state_net_guid = Some(2);
        }
        let out = combat(vec![lethal(250)], vec![d]);
        assert_eq!(out.events[1].target, None);
    }
}

#[test]
fn damage_and_death_need_mutual_uniqueness_in_one_open_round() {
    for (hits, deaths, attached, ambiguous) in [
        (&[250][..], &[150][..], 1, 0),
        (&[150], &[250], 1, 0),
        (&[149], &[250], 0, 0),
        (&[250], &[210, 290], 0, 2),
        (&[250], &[250, 250], 0, 2),
        (&[290, 210], &[250], 0, 1),
        (&[210, 350], &[150, 280], 0, 2),
        (&[390, 150], &[350, 160], 2, 0),
        (&[500], &[499], 0, 0),
        (&[501], &[495], 0, 0),
        (&[100], &[110], 0, 0),
    ] {
        let out = combat(
            hits.iter().copied().map(lethal).collect(),
            deaths.iter().copied().map(death).collect(),
        );
        let kills = &out.events[hits.len()..];
        assert_eq!(kills.len(), deaths.len());
        assert!(kills.iter().all(|k| (k.p, k.target) == (Some(1), Some(2))));
        assert_eq!(
            kills.iter().filter(|k| k.weapon == Some("Classic")).count(),
            attached
        );
        assert_eq!(
            out.diagnostics
                .get("ambiguousKillDamage")
                .copied()
                .unwrap_or_default(),
            ambiguous
        );
        assert_eq!(
            out.diagnostics
                .get("unmatchedKillDamage")
                .copied()
                .unwrap_or_default() as usize,
            deaths.len() - attached
        );
    }
}

#[test]
fn combat_does_not_merge_body_lifetimes_or_fill_missing_attackers() {
    for bad in 0..6 {
        let mut h = lethal(250);
        let mut d = death(250);
        match bad {
            0 => h.damage.event_instigator_pawn = 302,
            1 => h.damage.character = 304,
            2 => h.damage.damager_player_state = 0,
            3 => h.damage.event_instigator_pawn = 0,
            4 => d.round = gameplay::DeathRound::Boundary,
            _ => d.round = gameplay::DeathRound::Ambiguous,
        }
        let out = combat(vec![h], vec![d]);
        assert_eq!(out.events[0].weapon, Some("Classic"));
        assert_eq!(out.events[1].weapon, None);
        assert_eq!(out.diagnostics["unmatchedKillDamage"], 1);
    }
}

#[test]
fn refused_layers_are_partial_even_without_a_single_emitted_event() {
    let replay = summary();
    for (layer, reason) in [
        ("ability", "unplacedCast"),
        ("carry", "unresolvedCarrier"),
        ("progress", "invalidDefuseSection"),
        ("progress", "invalidProgress"),
        ("fuse", "invalidFuse"),
        ("damage", "unresolvedVictim"),
        ("damage", "damageWithoutPlayer"),
        ("revive", "unknownRevive"),
        ("revive", "unknownReviver"),
    ] {
        for (accepted, refused, expected) in [
            (false, false, "empty"),
            (false, true, "partial"),
            (true, true, "partial"),
            (true, false, "present"),
        ] {
            let mut out = Timeline::default();
            if accepted {
                out.events.push(Event {
                    kind: layer,
                    ..Default::default()
                });
            }
            if refused {
                count(&mut out.diagnostics, reason, 1);
            }
            let bundle = out.finish(vec![], vec![], &replay, 0);
            assert_eq!(bundle.counts()[layer], u64::from(accepted));
            assert_eq!(
                to_value(bundle).unwrap()["provenance"]["layers"][layer],
                expected
            );
        }
    }
}

#[test]
fn coverage_distinguishes_unavailable_empty_and_incomplete_sources() {
    let mut out = Timeline::default();
    for target in [Some(1), None] {
        out.events.push(Event {
            kind: "kill",
            target,
            ..Default::default()
        });
    }
    out.state(1, 0, 1, Change::Armor(None));
    out.state(2, 1, 1, Change::Armor(Some(0.)));
    count(&mut out.diagnostics, "ambiguousPawns", 1);
    count(&mut out.diagnostics, "unknownReset", 1);
    let b = out.finish(vec![], vec![], &summary(), 12);
    let (counts, layers) = (b.counts(), b.layers());
    assert!(layers.keys().eq(counts.keys()));
    for key in [
        "summon",
        "actorMotion",
        "mapClicks",
        "mapCursor",
        "smoke",
        "temporary",
        "overheal",
        "regenPool",
        "equippedSlot",
        "magazineAmmo",
        "reserveAmmo",
        "reloading",
        "hp",
    ] {
        assert_eq!(counts[key], 0);
        assert_eq!(layers[key], "unavailable");
    }
    assert_eq!(counts["armor"], 1);
    assert_eq!(counts["identifiedDeaths"], 1);
    assert_eq!(counts["kill"], 2);
    for key in [
        "players",
        "respawnPoses",
        "movement",
        "identifiedDeaths",
        "kill",
    ] {
        assert_eq!(layers[key], "partial");
    }
    assert_eq!(layers["revive"], "empty");
}

#[test]
fn final_interval_includes_observations_and_does_not_extend_a_later_duration() {
    let mut r = summary();
    r.metadata.info.length_in_ms = 60;
    assert_eq!(end_exclusive(&r, 49), 60);
    assert_eq!(end_exclusive(&r, 60), 61);
    r.frame_times = Some(crate::FrameTimeRange::at(0).union(crate::FrameTimeRange::at(80)));
    assert_eq!(end_exclusive(&r, 49), 81);
    for last in [100, u32::MAX] {
        let table = RoundTable {
            played: vec![PlayedRound {
                start_ms: Some(25),
                buy_end_ms: Some(last),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut out = Timeline::default();
        out.rounds(&table, 0, end_exclusive(&r, last), &Players::default())
            .unwrap();
        assert_eq!(out.rounds[0].end, u64::from(last) + 1);
        assert_eq!(out.rounds[0].live, Some(last));
    }
}

#[test]
fn casts_require_an_agreed_origin_and_a_time_inside_the_native_interval() {
    let p = Players {
        states: BTreeMap::from([(12, 1)]),
        ..Default::default()
    };
    for (phase, offset, end, reason) in [
        (4, 0.0625, 265, "estimatedCastTime"),
        (4, 0.0625, 264, "unplacedCast"),
        (4, -0.0625, 265, "invalidCastOffset"),
        (3, 0.0625, 265, "ambiguousCastClock"),
        (5, 0.0625, 2000, "ambiguousCastClock"),
        (6, 0.0625, 265, "missingCastTransition"),
    ] {
        let (h, table) = abilities::example_cast(phase, offset);
        let mut out = Timeline::default();
        out.rounds(&table, 0, end, &p).unwrap();
        out.casts(&p, &h, &table);
        assert_eq!(out.diagnostics[reason], 1);
        if reason == "estimatedCastTime" {
            assert_eq!(out.events.len(), 1);
            assert_eq!(out.events[0].t, 264);
        } else {
            assert!(out.events.is_empty());
            assert_eq!(out.diagnostics["unplacedCast"], 1);
        }
    }
}

#[test]
fn verified_resets_precede_native_boundaries_without_changing_death_evidence() {
    let starts = [100, 400].map(|time_ms| RoundStart {
        round_number: time_ms / 100,
        time_ms,
        event_row_ordinal: 0,
    });
    let mut table = RoundTable {
        starts: starts.to_vec(),
        ..Default::default()
    };
    let players = Players::default();
    let project = |table: &RoundTable| {
        let mut out = Timeline::default();
        out.rounds(table, 1, 500, &players).unwrap();
        out
    };
    let fallback = project(&table);
    assert_eq!(fallback.rounds.len(), 2);
    assert_eq!(fallback.rounds[0].start, 100);
    assert_eq!(fallback.rounds[0].end, 400);
    for d in starts {
        table.played.push(PlayedRound {
            open_ms: d.time_ms - 10,
            reset_ms: Some(d.time_ms - 10),
            declaration: Some(d),
            ..Default::default()
        });
    }
    let out = project(&table);
    assert_eq!(out.rounds[0].start, 90);
    assert_eq!(out.rounds[0].end, 390);
    assert_eq!(out.rounds[1].start, 390);
    assert_eq!(out.rounds[1].native_start, Some(400));
    assert!(
        to_value(&out.rounds[0])
            .unwrap()
            .get("nativeStart")
            .is_none()
    );
    table.played[1].reset_ms = Some(401);
    assert_eq!(project(&table).rounds[1].start, 400);
    table.played[1].reset_ms = Some(100);
    assert!(matches!(
        Timeline::default().rounds(&table, 1, 500, &players),
        Err(Error::Rounds)
    ));
}

#[test]
fn revival_uses_the_whole_call_and_requires_both_prior_and_roster_evidence() {
    let mut players = Players {
        states: BTreeMap::from([(6, 1)]),
        bodies: BTreeMap::from([(8, 1)]),
        ..Default::default()
    };
    let mut out = Timeline::default();
    for case in ["refused", "late", ""] {
        let h = lives::tests::collect(crate::wire::Route::Resurrect, case).unwrap();
        out.lives(&players, &h);
    }
    let h = lives::tests::collect(crate::wire::Route::Resurrect, "").unwrap();
    players.bodies.insert(8, 2);
    out.lives(&players, &h);
    assert_eq!(out.diagnostics["unknownRevive"], 3);
    assert_eq!(out.uncertain_lives, [1, 1]);
    assert_eq!(
        to_value(out.events).unwrap(),
        json!([{"kind":"revive","t":1,"p":1,"caster":1}])
    );
}
