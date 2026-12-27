//! Synthetic witnesses use the same clock for independent calls and writes.

use super::*;
use crate::gameplay::RecordProvenance;
use crate::wire::health::{Assist, AssistValues, FVector};

fn at(actor: u32, field_row_ordinal: u64) -> Position {
    Position {
        field_row_ordinal,
        source: RecordProvenance {
            time_ms: 140,
            packet_id: 1,
            channel_index: actor,
            actor_net_guid: actor,
            object_net_guid: Some(actor + 100),
        },
    }
}

pub(crate) fn hit(victim: u32, amount: f32, kills: i32, row: u64) -> Hit {
    let pawn = victim + 200;
    let damage = Damage {
        damage_taken: amount,
        damage_dealt: amount + 3.,
        killed_target: true,
        alive_after_damage: false,
        event_instigator: 0,
        damage_causer: 0,
        damage_origin: FVector {
            x: 0.,
            y: 0.,
            z: 0.,
        },
        equippable_used: 0,
        damage_icon_override: None,
        damage_type: 5,
        life_changes: None,
        event_instigator_pawn: 202,
        damager_player_state: 2,
        kill_credit_player_state: None,
        regional_damage: 0,
        character: pawn,
        net_timestamp: 0.,
        respawn_number: 1,
        life_change_event_index: 1,
        victim_respawn_number: 1,
        equippable_used_zoomed: false,
        equippable_used_in_focus_mode: false,
        point: None,
        assists: None,
        kills_for_killer: kills,
        kills_for_victim: 0,
        death_anim_montage: 0,
        death_montage_effect_override: 0,
        death_montage_effect_override_context: 0,
        death_montage_effect_override_is_queued: false,
    };
    Hit {
        fields: row..row + 30,
        position: at(pawn, row + 18),
        assists_position: None,
        player_state_link: at(pawn, 1),
        victim_spawn: Some(at(victim, 2)),
        prior_opposition: Some(victim >= 10),
        victim_player_state: victim,
        damage: Box::new(damage),
        suppression: None,
        bomb_explosion: false,
    }
}

fn assists(h: &mut Hit, items: &[(u32, u8)]) {
    h.assists_position = Some(at(h.damage.character, h.fields.start + 23));
    h.damage.assists = Some(
        items
            .iter()
            .map(|&(who, code)| Assist {
                values: AssistValues {
                    player_state_net_guid: who,
                    assist_type: code,
                    equippable: None,
                    tag_index: None,
                },
                equippable_class: None,
                equippable_package: None,
                tag_name: None,
            })
            .collect(),
    );
}

fn setup() -> (History, Vec<Action>) {
    let mut h = History {
        origin: Origin::Zero,
        ..History::default()
    };
    let mut actions = Vec::new();
    for state in [2, 4, 6, 10, 12, 14, 16, 18] {
        let team = if state < 10 { Team::Blue } else { Team::Red };
        let position = at(state, state.into());
        h.sides.insert(state, Side { position, team });
        actions.push(Action::Participation(
            position,
            state,
            Reason::Spawned {
                character: state + 200,
            },
        ));
    }
    (h, actions)
}

fn write(id: u32, counter: Counter, value: i32, row: u64) -> Action {
    Action::Write(
        counter,
        Write {
            position: at(id, row),
            value,
        },
    )
}

#[test]
fn five_to_four_live_players_per_call_floor_and_separate_pending_credit() {
    let (mut h, mut actions) = setup();
    h.hits = vec![
        hit(10, 12.75, 1, 30),
        hit(12, 7.5, 2, 70),
        hit(2, 50., 2, 110),
    ];
    h.hits[2].bomb_explosion = true;
    actions.extend([
        Action::Hit(0),
        write(2, Counter::Score, 162, 61),
        Action::Hit(1),
        write(2, Counter::Score, 349, 101),
        write(2, Counter::Kills, 2, 102),
        write(10, Counter::Deaths, 1, 103),
        write(12, Counter::Deaths, 1, 104),
        Action::Hit(2),
    ]);
    h.compare(actions).unwrap();
    assert_eq!(h.coverage.mismatched, 0);
    let mut scores = h.scores();
    assert_eq!(scores.next().unwrap().observed_delta, Some(162));
    let second = scores.next().unwrap();
    assert_eq!(second.observed_delta, Some(187));
    let points = second.points().unwrap();
    assert_eq!(
        (points.damage, points.kills, points.opposing_multi),
        (7, 130, 50)
    );
    assert_eq!(h.last(2, Counter::Score).unwrap().value, 349);
    assert_eq!(h.last(2, Counter::Deaths), None);
    assert_eq!(h.intervals[2].terms.len(), 2);
    assert_eq!(h.pending.len(), 1);
    assert_eq!(h.pending[0].terms[0].kind, Kind::Multi { opposing: false });
}

#[test]
fn damage_suppression_retains_kill_and_assists_are_relative_to_the_victim() {
    let (mut h, mut actions) = setup();
    let mut first = hit(10, 12.75, 1, 30);
    first.suppression = Some(Suppression::GrenadierAuxiliarySection);
    assists(&mut first, &[(4, 11), (6, 1), (12, 14)]);
    h.hits.push(first);
    actions.extend([
        Action::Hit(0),
        write(2, Counter::Score, 150, 60),
        write(4, Counter::Score, 25, 61),
        write(4, Counter::Assists, 1, 62),
        write(6, Counter::Assists, 1, 63),
    ]);
    h.compare(actions).unwrap();
    assert_eq!(h.coverage.mismatched, 0);
    assert_eq!(h.coverage.same_side_assists, 1);
    let term = h.intervals[1].terms[0];
    assert_eq!((term.field_row_ordinal, term.kind.points()), (53, 25));
    assert_eq!(h.last(12, Counter::Assists), None);
    assert!(h.pending.iter().any(|p| p.player_state_net_guid == 6
        && p.counter == Counter::Score
        && p.terms[0].kind.points() == 0));
}

#[test]
fn first_write_baseline_retains_earlier_terms_and_mismatches_never_correct_wire() {
    let (mut h, mut actions) = setup();
    h.origin = Origin::FirstWrite;
    for row in [30, 70, 110] {
        let mut observation = hit(10, 1.75, 0, row);
        observation.damage.killed_target = false;
        h.hits.push(observation);
    }
    actions.extend([
        Action::Hit(0),
        write(2, Counter::Score, 100, 60),
        Action::Hit(1),
        Action::Hit(2),
        write(2, Counter::Score, 102, 141),
        write(2, Counter::Score, -3, 142),
    ]);
    h.compare(actions).unwrap();
    assert_eq!(h.intervals[0].matches(), None);
    assert_eq!(h.intervals[0].expected_delta(), 1);
    assert_eq!(h.intervals[1].matches(), Some(true));
    assert_eq!(h.intervals[2].matches(), Some(false));
    assert_eq!(h.intervals[2].observed_delta, Some(-105));
    assert_eq!(h.last(2, Counter::Score).unwrap().value, -3);
    assert_eq!(
        (
            h.coverage.no_baseline,
            h.coverage.compared,
            h.coverage.mismatched
        ),
        (1, 2, 1)
    );
}

#[test]
fn respawn_is_idempotent_penalties_change_the_tier_and_null_type_does_not_remove() {
    let (mut h, mut actions) = setup();
    let mut first = hit(10, 1., 0, 30);
    first.damage.damage_type = 0;
    h.hits.extend([first, hit(10, 1., 1, 70)]);
    actions.extend([
        Action::Participation(
            at(10, 21),
            10,
            Reason::Respawn {
                character: 210,
                link: at(210, 2),
            },
        ),
        Action::Participation(at(12, 22), 12, Reason::Away { penalized: true }),
        Action::Hit(0),
        Action::Hit(1),
        write(2, Counter::Score, 132, 100),
    ]);
    h.compare(actions).unwrap();
    assert!(!h.participation[8].changed);
    assert_eq!(h.coverage.null_type_lethals, 1);
    assert_eq!(h.intervals[0].points().unwrap().kills, 130);
    assert_eq!(h.intervals[0].matches(), Some(true));
}

#[test]
fn unknown_assist_or_missing_victim_is_not_a_zero_weight_term() {
    let (mut h, mut actions) = setup();
    let mut bad = hit(10, 12., 1, 30);
    assists(&mut bad, &[(4, 16)]);
    h.hits.push(bad);
    actions.push(Action::Hit(0));
    assert_eq!(h.compare(actions), Err(Error::Damage { row: 53 }));
    let (mut h, mut actions) = setup();
    h.hits.push(hit(10, 1., 1, 30));
    actions.extend([
        Action::Participation(at(10, 20), 10, Reason::Away { penalized: true }),
        Action::Hit(0),
    ]);
    assert_eq!(h.compare(actions), Err(Error::Roster { row: 48 }));
}

#[test]
fn class_and_outer_disambiguate_the_two_damage_exceptions() {
    use crate::PacketSchema;
    use crate::groups::GRENADIER;
    use crate::wire::health::Change;
    use vrf_schema::{NetGuidCache, NetworkGuid};

    let mut cache = NetGuidCache::new();
    let mut d = hit(10, 4., 0, 30).damage;
    cache
        .set_net_guid_path(5, "DmgType_FallDamage_C", Some(NetworkGuid(7)))
        .unwrap();
    cache.set_net_guid_path(7, "/Game/Other", None).unwrap();
    assert!(source::exceptions(PacketSchema(&cache), GRENADIER, &d).is_none());
    cache
        .set_net_guid_path(7, "/Game/DamageTypesShared/DmgType_FallDamage", None)
        .unwrap();
    assert_eq!(
        source::exceptions(PacketSchema(&cache), GRENADIER, &d),
        Some((Some(Suppression::FallDamage), false))
    );
    cache
        .set_net_guid_path(5, "Other_C", Some(NetworkGuid(7)))
        .unwrap();
    let change = |component_net_guid| Change {
        component_net_guid,
        life_result: 2.,
        delta_life: -1.,
        alive_after_change: true,
    };
    for last in [0, 94] {
        d.life_changes = Some(vec![change(80), change(90), change(last)]);
        cache
            .set_net_guid_path(90, "HealthDamageSection", Some(NetworkGuid(20)))
            .unwrap();
        assert_eq!(
            source::exceptions(PacketSchema(&cache), GRENADIER, &d),
            None
        );
        cache
            .set_net_guid_path(90, "HealthDamageSection", Some(NetworkGuid(d.character)))
            .unwrap();
        assert_eq!(
            source::exceptions(PacketSchema(&cache), GRENADIER, &d),
            Some((Some(Suppression::GrenadierAuxiliarySection), false))
        );
        assert_eq!(
            source::exceptions(PacketSchema(&cache), "Other", &d),
            Some((None, false))
        );
    }
    cache
        .set_net_guid_path(94, "Section", Some(NetworkGuid(d.character)))
        .unwrap();
    assert_eq!(
        source::exceptions(PacketSchema(&cache), GRENADIER, &d),
        Some((None, false))
    );
    for package in [
        "/Game/DmgType_ObjectiveBombPlantExplosion",
        "/Game/GameModes/Bomb/DmgType_ObjectiveBombPlantExplosion",
    ] {
        cache
            .set_net_guid_path(
                5,
                "DmgType_ObjectiveBombPlantExplosion_C",
                Some(NetworkGuid(7)),
            )
            .unwrap();
        cache.set_net_guid_path(7, package, None).unwrap();
        assert_eq!(
            source::exceptions(PacketSchema(&cache), "Other", &d),
            Some((None, true))
        );
    }
}

#[test]
fn loss_of_either_damage_route_and_repeated_metadata_poison_the_builder() {
    use crate::gameplay::tests::batch;
    use crate::{ReplayReader, ReplayRecords};
    let summary = ReplayReader
        .read(&vrf_testkit::replay_preamble(), |_| Ok::<_, ()>(()))
        .unwrap();
    let metadata = ReplayEvent::Metadata(&summary.metadata);
    let mut b = Builder::default();
    b.observe(&metadata).unwrap();
    assert_eq!(b.observe(&metadata), Err(Error::Incomplete));
    assert_eq!(
        b.finish(&summary, Origin::FirstWrite),
        Err(Error::Incomplete)
    );
    for &route in Builder::WIRE_ROUTES {
        let mut b = Builder::default();
        b.observe(&metadata).unwrap();
        let records = ReplayRecords {
            wire_routes: Routes::only(&[route]),
            wire_values: Some(&[]),
            ..batch(&[], &[])
        };
        assert_eq!(
            b.observe(&ReplayEvent::Records(records)),
            Err(Error::MissingWire)
        );
        assert_eq!(b.observe(&metadata), Err(Error::MissingWire));
        assert_eq!(b.finish(&summary, Origin::Zero), Err(Error::MissingWire));
    }
}

#[test]
fn route_coverage_must_match_even_with_both_routes_selected() {
    for drift in [None, Some(Route::DamageBase), Some(Route::DamagePoint)] {
        let mut builder = Builder::default();
        let mut summary = crate::ReplayReader
            .read_with_options(
                &vrf_testkit::replay_preamble(),
                ReadOptions::default().with_wire_routes(Builder::WIRE_ROUTES),
                |event| builder.observe(&event),
            )
            .unwrap();
        if let Some(route) = drift {
            summary
                .wire_counts
                .as_mut()
                .unwrap()
                .get_mut(route)
                .observed += 1;
        }
        let result = builder.finish(&summary, Origin::FirstWrite);
        if drift.is_some() {
            assert_eq!(result, Err(Error::Incomplete));
        } else {
            assert!(result.unwrap().intervals.is_empty());
        }
    }
}

#[test]
fn write_delta_widens_before_subtraction_and_requires_one_ordered_component() {
    for (row, component) in [(61, 102), (60, 102), (59, 102), (61, 104)] {
        let (mut h, mut actions) = setup();
        let Action::Write(counter, mut next) = write(2, Counter::Score, i32::MAX, row) else {
            unreachable!()
        };
        next.position.source.object_net_guid = Some(component);
        actions.push(write(2, counter, i32::MIN, 60));
        actions.push(Action::Write(counter, next));
        let result = h.compare(actions);
        if row == 61 && component == 102 {
            result.unwrap();
            assert_eq!(h.intervals[1].observed_delta, Some(4_294_967_295));
        } else {
            assert_eq!(result, Err(Error::Incomplete));
            assert_eq!(h.intervals.len(), 1);
        }
    }
}

#[test]
fn each_credit_must_fall_strictly_between_the_adjacent_writes() {
    for rows in [&[40][..], &[39], &[41], &[59], &[60], &[61], &[62, 48]] {
        let (mut h, mut actions) = setup();
        actions.push(write(2, Counter::Score, 0, 40));
        for &row in rows {
            let mut n = hit(10, 1., 0, row - 18);
            n.damage.killed_target = false;
            actions.push(Action::Hit(h.hits.len()));
            h.hits.push(n);
        }
        actions.push(write(2, Counter::Score, 1, 60));
        let result = h.compare(actions);
        if rows.iter().all(|row| (41..60).contains(row)) {
            result.unwrap();
            assert_eq!(h.intervals[1].matches(), Some(true));
        } else {
            assert_eq!(result, Err(Error::Incomplete), "{rows:?}");
            assert_eq!(h.intervals.len(), 1);
        }
    }
}

#[test]
fn score_requires_a_prior_owned_pointer_live_declaration_and_matching_overlay() {
    use crate::gameplay::tests::{batch, declaration, group};
    use crate::groups::BOMB_PLAYER_STATE;
    use crate::{ActorRecord, FieldRecord, FieldValue, PacketSchema, ReplayRecords};
    use vrf_schema::{NetGuidCache, NetworkGuid};

    const SCORE: &str = "/Script/ShooterGame.PlayerScoreComponent";
    for (branch, slot) in [("11.06", 34), ("12.05", 34), ("12.06", 37)] {
        for mutation in 0..=7 {
            let mut cache = NetGuidCache::new();
            group(
                &mut cache,
                1,
                BOMB_PLAYER_STATE,
                &[(slot, "PlayerScoreComponent", 2_775_027_286)],
            );
            if mutation != 3 {
                group(&mut cache, 2, SCORE, &[(2, "Score", 2_734_335_126)]);
            }
            for id in [10, 12] {
                cache
                    .set_net_guid_path(
                        id,
                        "PlayerScoreComponent",
                        Some(NetworkGuid(if mutation == 2 { 6 } else { 4 })),
                    )
                    .unwrap();
            }
            let actor = ActorRecord {
                packet_id: 1,
                actor_net_guid: 4,
                channel_index: 4,
                event: "open",
                class_path: Some(BOMB_PLAYER_STATE.into()),
                ..ActorRecord::default()
            };
            let pointer = FieldRecord {
                handle: slot,
                field_name: Some("PlayerScoreComponent".into()),
                compatible_checksum: Some(2_775_027_286),
                ..declaration(1, 4, 10)
            };
            let score = FieldRecord {
                handle: 2,
                object_net_guid: Some(if mutation == 4 { 12 } else { 10 }),
                group_path: SCORE.into(),
                field_name: Some("Score".into()),
                compatible_checksum: Some(2_734_335_126),
                bit_count: if mutation == 6 { 31 } else { 32 },
                raw_bits: Some(320_i32.to_le_bytes().to_vec().into()),
                value: FieldValue::I64(if mutation == 5 { 321 } else { 320 }),
                channel_index: if mutation == 7 { 3 } else { 4 },
                ..declaration(1, 4, 0)
            };
            let mut fields = [pointer, score];
            if mutation == 1 {
                fields.swap(0, 1);
            }
            let mut b = Builder {
                layout: source::Layout::new(&format!("++Ares-Core+release-{branch}")).unwrap(),
                ..Default::default()
            };
            let result = b.records(ReplayRecords {
                schema: PacketSchema(&cache),
                fields: &fields,
                actors: &[actor],
                wire_routes: Routes::only(Builder::WIRE_ROUTES),
                wire_values: Some(&[]),
                ..batch(&[], &[])
            });
            let expected = match mutation {
                0 => Ok(()),
                1 | 2 => Err(Error::Binding { row: 0 }),
                4 | 7 => Err(Error::Binding { row: 1 }),
                3 | 5 | 6 => Err(Error::Field {
                    row: 1,
                    field: "Score",
                }),
                _ => unreachable!(),
            };
            assert_eq!(result, expected, "{branch} mutation {mutation}");
            if mutation == 0 {
                let [Action::Write(Counter::Score, w)] = &b.actions[..] else {
                    panic!()
                };
                assert_eq!((w.position.field_row_ordinal, w.value), (1, 320));
            } else {
                assert!(b.actions.is_empty());
            }
        }
    }
}

#[test]
fn prior_opposition_needs_reciprocal_victim_and_two_earlier_owned_teams() {
    use crate::gameplay::tests::{batch, declaration, group};
    use crate::groups::{BOMB_PLAYER_STATE as STATE, GRENADIER};
    use crate::wire::{
        Observation, Value,
        health::{Call, Update},
    };
    use crate::{ActorRecord, FieldRecord, FieldValue, PacketSchema, ReplayRecords};
    use vrf_schema::{NetGuidCache, NetworkGuid};

    const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
    let mut cache = NetGuidCache::new();
    group(
        &mut cache,
        1,
        STATE,
        &[(198, "SpawnedCharacter", 1413303948)],
    );
    group(&mut cache, 2, GRENADIER, &[(14, "PlayerState", 3964024390)]);
    group(&mut cache, 3, TEAM, &[(2, "241", 965928656)]);
    let actors = [(2, STATE), (10, STATE), (210, GRENADIER)].map(|(id, class)| ActorRecord {
        event: "open",
        actor_net_guid: id,
        channel_index: id,
        packet_id: 1,
        class_path: Some(class.into()),
        ..Default::default()
    });
    let team = |state, code| FieldRecord {
        handle: 2,
        field_name: Some("241".into()),
        compatible_checksum: Some(965928656),
        object_net_guid: Some(state + 100),
        group_path: TEAM.into(),
        bit_count: 8,
        raw_bits: Some(vec![code].into()),
        value: FieldValue::I64(code.into()),
        ..declaration(1, state, 0)
    };
    for (case, prior, retro) in [
        ("enemy", Some(true), Some(true)),
        ("friendly", Some(false), Some(false)),
        ("late source", None, Some(true)),
        ("late victim", None, Some(true)),
        ("unknown", None, None),
        ("foreign", None, None),
        ("stale", None, Some(true)),
        ("cleared", None, Some(true)),
        ("contested", None, Some(true)),
    ] {
        for state in [2, 10] {
            let name = if case == "foreign" && state == 2 {
                "WrongTeam"
            } else {
                "BombTeam"
            };
            cache
                .set_net_guid_path(state + 100, name, Some(NetworkGuid(state)))
                .unwrap();
        }
        let mut fields = vec![
            FieldRecord {
                group_path: GRENADIER.into(),
                field_name: Some("PlayerState".into()),
                compatible_checksum: Some(3964024390),
                ..declaration(1, 210, 10)
            },
            FieldRecord {
                handle: 198,
                ..declaration(1, 10, 210)
            },
            team(2, u8::from(case != "friendly")),
            team(10, 0),
        ];
        if let Some((state, pawn)) = match case {
            "stale" => Some((10, 212)),
            "cleared" => Some((10, 0)),
            "contested" => Some((2, 210)),
            _ => None,
        } {
            fields.push(FieldRecord {
                handle: 198,
                ..declaration(1, state, pawn)
            });
        }
        let mut damage = hit(10, 4., 0, 0).damage;
        damage.damage_type = 0;
        damage.killed_target = false;
        if case == "unknown" {
            damage.damager_player_state = 12;
        }
        if case == "late source" {
            fields.swap(2, 3);
        }
        let start = if matches!(case, "late source" | "late victim") {
            3
        } else {
            fields.len()
        };
        fields.insert(
            start,
            FieldRecord {
                compatible_checksum: Some(1975676705),
                ..declaration(1, 210, 210)
            },
        );
        let call = Observation {
            fields: start..start + 1,
            route: Route::DamageBase,
            value: Ok(Value::Health(Call {
                rpc_bits: 41,
                parameter_bits: 16,
                parameter_count: 1,
                update: Update::Damage(damage),
            })),
        };
        let mut b = Builder {
            layout: source::Layout::new("++Ares-Core+release-13.11").unwrap(),
            ..Default::default()
        };
        let result = b.records(ReplayRecords {
            schema: PacketSchema(&cache),
            fields: &fields,
            actors: &actors,
            wire_routes: Routes::only(Builder::WIRE_ROUTES),
            wire_values: Some(&[call]),
            ..batch(&[], &[])
        });
        if case == "foreign" {
            assert_eq!(result, Err(Error::Binding { row: 2 }));
            continue;
        }
        result.unwrap();
        let h = b.history;
        assert_eq!(h.hits[0].prior_opposition, prior, "{case}");
        assert_eq!(h.retrospective_opposition(0), retro, "{case}");
        assert_eq!(
            h.attributed_hits().next().map(|(_, opposed)| opposed),
            prior
        );
        let ambiguous = matches!(case, "stale" | "cleared" | "contested");
        assert_eq!(
            h.hits[0].victim_spawn.map(|p| p.field_row_ordinal),
            (!ambiguous).then_some(1)
        );
        assert_eq!(h.coverage.without_reciprocal, u64::from(ambiguous));
        assert_eq!(
            h.coverage.without_prior_teams,
            u64::from(!ambiguous && prior.is_none())
        );
    }
}

#[test]
fn unknown_sections_keep_both_damage_totals_and_cannot_certify_a_score() {
    use crate::{PacketSchema, groups::GRENADIER, wire::health::Change};
    use vrf_schema::{NetGuidCache, NetworkGuid};

    let mut cache = NetGuidCache::new();
    cache
        .set_net_guid_path(90, "HealthDamageSection", Some(NetworkGuid(210)))
        .unwrap();
    let change = |component_net_guid| Change {
        component_net_guid,
        life_result: 2.,
        delta_life: -1.,
        alive_after_change: true,
    };
    let (mut h, mut actions) = setup();
    for (i, (section, registered, score)) in [
        (0, false, 0),
        (94, false, 0),
        (94, false, 12),
        (94, true, 24),
    ]
    .into_iter()
    .enumerate()
    {
        if registered {
            cache
                .set_net_guid_path(94, "OrdinarySection", Some(NetworkGuid(210)))
                .unwrap();
        }
        let row = 30 + 40 * i as u64;
        let mut source = hit(10, 12.75, 0, row);
        source.damage.damage_type = 0;
        source.damage.killed_target = false;
        source.damage.life_changes = Some(vec![change(80), change(90), change(section)]);
        source.suppression = source::exceptions(PacketSchema(&cache), GRENADIER, &source.damage)
            .unwrap()
            .0;
        assert_eq!(source.unsuppressed_damage_points(), Some(12));
        assert_eq!(
            source.unresolved_section(),
            (section != 0 && !registered).then_some(section)
        );
        h.hits.push(source);
        actions.extend([Action::Hit(i), write(2, Counter::Score, score, row + 30)]);
    }
    h.compare(actions).unwrap();
    assert_eq!(h.coverage.compared, 2);
    assert_eq!(h.coverage.inconclusive, 2);
    assert_eq!(h.coverage.mismatched, 0);
    let [null, unknown, late, known] = &h.intervals[..] else {
        panic!()
    };
    assert_eq!(null.matches(), Some(true));
    assert_eq!(unknown.measured_matches(), Some(true));
    assert_eq!(late.measured_matches(), Some(false));
    assert_eq!(known.matches(), Some(true));
    for i in [unknown, late] {
        assert_eq!(i.unresolved_sections, 1);
        assert_eq!(i.matches(), None);
        assert_eq!(i.expected_delta(), 0);
        assert_eq!(i.unsuppressed_delta(), 12);
    }
    assert_eq!(known.suppressed_damage, 0);
    assert_eq!(known.unsuppressed_delta(), 12);
    assert_eq!(known.expected_delta(), 12);
}

#[test]
fn unsuppressed_damage_rejects_nonfinite_negative_and_out_of_range_values() {
    for amount in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -1.,
        4_294_967_296.,
    ] {
        let (mut h, mut actions) = setup();
        let item = hit(10, amount, 0, 30);
        assert_eq!(item.unsuppressed_damage_points(), None);
        h.hits.push(item);
        actions.push(Action::Hit(0));
        assert_eq!(h.compare(actions), Err(Error::Damage { row: 48 }));
    }
}
