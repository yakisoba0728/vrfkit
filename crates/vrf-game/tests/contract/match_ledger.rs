#![forbid(unsafe_code)]

//! Native events precede the independent row history in this test stream.
//! Even a complete late write must satisfy both directions of the join.
use super::support::*;
use vrf_game::{DeathRound, IdentityStatus, KillMatch, MatchError};
use vrf_records::{ActorRecord, FieldRecord, FieldValue};
use vrf_testkit::event::EventKind::{self, CharacterDeath, RoundStarted};

const CHARACTER: &str = "/Game/Characters/Synthetic.Synthetic_C";
const STATS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";
const DEATH: EventKind = CharacterDeath {
    instigator: 20,
    victim: 22,
};
fn player(id: u32, time: u32, state: u32) -> FieldRecord {
    at(
        reference(
            field(id, CHARACTER, 14, "PlayerState", 3_964_024_390),
            state,
        ),
        time,
    )
}
fn actors() -> [ActorRecord; 2] {
    [20, 22].map(|id| boundary(id, CHARACTER, "open", 1))
}
fn kill(i: u32, time: u32, revision: bool) -> Vec<FieldRecord> {
    use FieldValue::*;
    let mut rows = Vec::new();
    let mut add = |key: &str, value| {
        let mut row = at(
            field(10, STATS, 0, &format!("KillData[{i}].{key}"), 0),
            time,
        );
        row.object_net_guid = Some(6);
        row.value = value;
        rows.push(row);
    };
    if !revision {
        for (key, value) in [
            ("Victim", I64(12)),
            ("KillingEquippableClass", I64(4)),
            ("WeaponTheme", Str("Synthetic".into())),
            ("DamageType", I64(8)),
            ("DamageTaken", F64(100.)),
            ("DamageRegion", I64(2)),
            ("GameTimeElapsed", F64(1.)),
            ("RoundTimestamp", F64(0.5)),
            ("RoundNumber", I64(1)),
        ] {
            add(key, value);
        }
    }
    add("bDidKillTriggerFinisher", Bool(revision));
    let mut parent = at(field(10, STATS, 2, "KillData", 1_493_759_848), time);
    parent.object_net_guid = Some(6);
    rows.push(parent);
    rows
}
fn bindings() -> Vec<FieldRecord> {
    vec![player(20, 1, 10), player(22, 1, 12)]
}

#[test]
fn lag_is_forward_inclusive_and_revisions_never_compete() {
    for (stamp, lag) in [(99, None), (100, Some(0)), (150, Some(50)), (151, None)] {
        let rows = [bindings(), kill(3, stamp, false), kill(3, 160, true)].concat();
        let h = match_history(
            &[(5, RoundStarted(1)), (100, DEATH)],
            &rows,
            &actors(),
            false,
        )
        .unwrap()
        .ledger;
        assert!(h.kill_data_supported);
        assert_eq!(h.kill_data_parents, 2);
        assert_eq!(
            h.deaths[0].corroboration,
            lag.map_or(KillMatch::NoCandidate, |replication_lag_ms| {
                KillMatch::Matched {
                    observation_index: 0,
                    replication_lag_ms,
                }
            })
        );
        assert_eq!(h.matched(), usize::from(lag.is_some()));
        assert_eq!(h.unmatched().count(), usize::from(lag.is_none()));
        let revision = &h.observations[1];
        assert_eq!(revision.revises, Some(0));
        assert_eq!(revision.parent_row_ordinal, rows.len() as u64 - 1);
        assert_eq!(revision.update.triggered_finisher, Some(true));
        assert_eq!(revision.candidate_deaths, 0);
        assert_eq!(revision.matched_death, None);
    }
}

#[test]
fn ambiguity_is_mutual_and_another_killer_is_only_context() {
    for (native, writes) in [(1, 2), (2, 1), (2, 2)] {
        let mut events = vec![(5, RoundStarted(1))];
        events.extend(std::iter::repeat_n((100, DEATH), native));
        let mut fields = bindings();
        for i in 0..writes {
            fields.extend(kill(i, 120, false));
        }
        let h = match_history(&events, &fields, &actors(), false)
            .unwrap()
            .ledger;
        assert_eq!(h.matched(), 0);
        assert!(h.deaths.iter().all(|d| d.corroboration
            == KillMatch::Ambiguous {
                candidates: writes as usize
            }));
        assert!(h.unmatched().all(|o| o.candidate_deaths == native));
    }
    let mut rows = bindings();
    rows[0] = player(20, 1, 14);
    rows.extend(kill(0, 150, false));
    let h = match_history(
        &[(5, RoundStarted(1)), (100, DEATH)],
        &rows,
        &actors(),
        false,
    )
    .unwrap()
    .ledger;
    assert_eq!(h.matched(), 0);
    assert_eq!(h.different_killers(&h.observations[0]).count(), 1);
}

#[test]
fn rejects_orphan_revisions_recycled_components_and_unexpanded_assists() {
    for fault in 0..7 {
        let mut base = kill(1, 120, false);
        match fault {
            0 => base = kill(1, 120, true),
            1 => base[4].value = FieldValue::F64(f64::NAN),
            2 => base[0].value = FieldValue::I64(-1),
            3 => base.extend(kill(1, 130, false)),
            4 => {
                let mut more = kill(2, 130, false);
                for f in &mut more {
                    f.actor_net_guid = 14;
                }
                base.extend(more);
            }
            5 => base.iter_mut().for_each(|f| f.object_net_guid = Some(10)),
            _ => {
                let mut parent = base[0].clone();
                parent.handle = 6;
                parent.field_name = Some("KillData[1].AssistingPlayers".into());
                base.insert(1, parent);
            }
        }
        assert_eq!(
            match_history(&[], &base, &[], false),
            Err(MatchError::KillData)
        );
    }
    assert_eq!(
        match_history(&[], &[player(20, 1, 20)], &[], false),
        Err(MatchError::Field("character PlayerState"))
    );
}

#[test]
fn close_and_reuse_reset_identity_while_dormancy_preserves_the_first_open() {
    use IdentityStatus::*;
    let mut life = actors().to_vec();
    for (edge, t) in [("dormant", 4), ("open", 5), ("close", 6), ("open", 8)] {
        life.push(boundary(20, CHARACTER, edge, t));
    }
    let mut fields = bindings();
    for (t, id) in [(3, 14), (3, 14), (9, 16), (9, 18), (11, 0)] {
        fields.push(player(20, t, id));
    }
    let mut untyped = player(20, 13, 18);
    untyped.value = FieldValue::None;
    fields.push(untyped);
    let mut events = vec![
        (2, RoundStarted(1)),
        (2, RoundStarted(2)),
        (6, RoundStarted(3)),
    ];
    events.extend((0..=14).map(|t| (t, DEATH)));
    let ledger = match_history(&events, &fields, &life, false)
        .unwrap()
        .ledger;
    assert_eq!(ledger.actor_wakes, 1);
    let deaths = ledger.deaths;
    assert_eq!(deaths[1].round, DeathRound::NoPriorRound);
    assert_eq!(deaths[2].round, DeathRound::Boundary);
    assert_eq!(deaths[3].round, DeathRound::Ambiguous);
    assert!(matches!(deaths[7].round,DeathRound::Resolved(r) if r.round_number==3));
    assert_eq!(deaths[5].killer.actor_open_row, Some(0));
    assert_eq!(&*deaths[5].killer.mapping_field_rows, &[2, 3]);
    assert_eq!(deaths[10].killer.actor_open_row, Some(5));
    assert_eq!(
        deaths.iter().map(|d| d.killer.status).collect::<Vec<_>>(),
        [
            NoPriorActorOpen,
            EventTimeLifecycleBoundary,
            Resolved,
            EventTimeMappingBoundary,
            Resolved,
            Resolved,
            EventTimeLifecycleBoundary,
            ActorClosed,
            EventTimeLifecycleBoundary,
            EventTimeMappingBoundary,
            AmbiguousPlayerState,
            EventTimeMappingBoundary,
            NullPlayerState,
            EventTimeMappingBoundary,
            UntypedPlayerState
        ]
    );
}

#[test]
fn lifecycle_regressions_disqualify_even_earlier_events() {
    let mut life = actors().to_vec();
    life.push(boundary(20, CHARACTER, "close", 40));
    life.push(boundary(20, CHARACTER, "open", 39));
    let d = match_history(&[(25, DEATH)], &bindings(), &life, false)
        .unwrap()
        .ledger
        .deaths
        .remove(0);
    assert_eq!(d.killer.status, IdentityStatus::LifecycleTimeRegression);
    assert_eq!(d.victim.status, IdentityStatus::Resolved);
    assert_eq!(d.killer.player_state_net_guid, None);
}

#[test]
fn out_of_order_updates_keep_their_original_indexes_across_keys_and_lag_windows() {
    let mut other = kill(0, 110, false);
    for row in &mut other {
        row.actor_net_guid = 14;
        row.object_net_guid = Some(8);
    }
    let rows = [bindings(), kill(0, 250, false), other, kill(1, 100, false)].concat();
    let h = match_history(
        &[(5, RoundStarted(1)), (100, DEATH), (200, DEATH)],
        &rows,
        &actors(),
        false,
    )
    .unwrap()
    .ledger;
    assert_eq!(h.observations[0].matched_death, Some(1));
    assert_eq!(h.observations[1].candidate_deaths, 0);
    assert_eq!(h.observations[2].matched_death, Some(0));
    assert_eq!(
        h.deaths[1].corroboration,
        KillMatch::Matched {
            observation_index: 0,
            replication_lag_ms: 50,
        }
    );
}

#[test]
fn report_preserves_numeric_boundaries_and_optional_values() {
    use vrf_engine::{ReplayEvent, ReplayRecords, Routes};
    use vrf_game::MatchBuilder;

    let mut replay = summary(Routes::GAMEPLAY);
    let mut builder = MatchBuilder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let rows = kill(0, 120, false);
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            fields: &rows,
            wire_routes: Routes::GAMEPLAY,
            wire_values: Some(&[]),
            ..Default::default()
        }))
        .unwrap();
    count(&mut replay, &rows, &[], &[]);
    let mut game = builder.finish(&replay).unwrap();

    game.unknown_events = u64::MAX;
    let kill = &mut game.ledger.observations[0];
    kill.candidate_deaths = usize::MAX;
    kill.update.source.time_ms = u32::MAX;
    kill.update.damage_region = Some(i64::MIN);
    kill.update.damage_taken = Some(-0.0);
    kill.update.round_number = Some(i64::MAX);
    let json = game.to_json(&replay).unwrap();
    for (key, expected) in [
        ("unknown_events", u64::MAX.to_string()),
        ("candidate_deaths", usize::MAX.to_string()),
        ("time_ms", u32::MAX.to_string()),
        ("damage_region", i64::MIN.to_string()),
        ("damage_taken", (-0.0_f64).to_string()),
        ("round_number", i64::MAX.to_string()),
        ("triggered_finisher", "false".to_owned()),
        ("revises", "null".to_owned()),
    ] {
        assert!(json.contains(&format!("\"{key}\": {expected},")), "{key}");
    }
}
