#![forbid(unsafe_code)]

//! Physical grouping is independent of subsequent match-level joins.
use super::{STATE, support::*};
use vrf_decode::{
    Observation, Route, Routes, Value,
    structs::{EliminatedTeam, RoundResult, RoundResultUpdate, TeamRoundResult},
};
use vrf_engine::ReplayRecords;
use vrf_game::{
    DamageKind, Team, damage_events, kill_events, round_info_events, round_result_events,
    round_result_update, team_economy_events,
};
use vrf_records::{
    FieldRecord,
    FieldValue::{self, *},
};
use vrf_testkit::schema::{Guid, Snapshot};

const DAMAGE: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const KILLS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";

fn row(group: &str, name: &str, value: FieldValue) -> FieldRecord {
    let mut f = field(2, group, 4, name, 0);
    f.value = value;
    f
}
fn hit(suffix: &str, value: FieldValue) -> FieldRecord {
    row(
        DAMAGE,
        &format!("MulticastNotifyDamage_Point.{suffix}"),
        value,
    )
}

#[test]
fn repeated_members_separate_invocations_and_malformed_members_refuse_the_whole_hit() {
    let mut other = hit("Character", I64(4));
    other.channel_index = 7;
    let rows = [
        hit("Character", I64(2)),
        hit("DamageTaken", F64(12.5)),
        hit("DamageTaken", F64(3.0)),
        hit("bIsWallPenetration", Bool(false)),
        other,
        hit("DamageTaken", I64(9)),
        hit("Character", I64(8)),
        row(DAMAGE, "MulticastNotifyDamage_Base.Character", I64(0)),
        row(DAMAGE, "Other", I64(1)),
        row(DAMAGE, "MulticastNotifyDamage_Base.DamageTaken", F64(0.0)),
    ];
    let out = damage_events(&rows);
    assert_eq!((out.items.len(), out.refused), (5, 1));
    assert_eq!(out.items[0].damage_taken, Some(12.5));
    assert_eq!(out.items[1].wall_penetration, Some(false));
    assert!(out.items[1].character.is_none());
    assert_eq!(out.items[2].source.channel_index, 7);
    assert_eq!(out.items[3].kind, DamageKind::Base);
    assert_eq!(out.items[3].character.unwrap().net_guid, 0);
    assert_eq!(out.items[4].damage_taken, Some(0.0));
}

#[test]
fn an_incomplete_raw_call_refuses_only_a_matching_preceding_rpc() {
    let first = hit("DamageTaken", F64(4.0));
    let mut end = row(DAMAGE, "MulticastNotifyDamage_Point", None);
    let project = |end: &FieldRecord| damage_events(&[first.clone(), end.clone()]);
    assert_eq!(project(&end).items.len(), 1);
    end.raw_bits = Option::None;
    end.bit_count = 2;
    assert_eq!(project(&end).refused, 1);
    end.raw_bits = Some(vec![].into());
    assert_eq!(project(&end).refused, 1);
    end.handle += 1;
    assert_eq!(project(&end).refused, 0);
    end.handle -= 1;
    end.object_net_guid = Some(8);
    assert_eq!(project(&end).items.len(), 1);
}

#[test]
fn nested_sparse_members_keep_slots_and_ignore_noncanonical_indices() {
    let out = damage_events(&[
        hit("LifeChangeEvents[7].LifeResult", F64(0.0)),
        hit("LifeChangeEvents[7].bAliveAfterChange", Bool(false)),
        hit("LifeChangeEvents[1].DeltaLife", F64(-5.0)),
        hit("LifeChangeEvents[2].Unknown", Bool(true)),
        hit("LifeChangeEvents[07].LifeResult", F64(1.0)),
        hit("LifeChangeEvents[+7].LifeResult", F64(2.0)),
    ]);
    let values = &out.items[0].life_changes;
    assert_eq!(values.iter().map(|x| x.index).collect::<Vec<_>>(), [1, 7]);
    assert_eq!(values[1].alive_after_change, Some(false));
    assert_eq!(values[1].life_result, Some(0.0));

    let values = kill_events(&[
        row(
            KILLS,
            "KillData[4].AssistingPlayers[7].AssistingPlayers",
            I64(42),
        ),
        row(
            KILLS,
            "KillData[4].AssistingPlayers[1].AssistingPlayers",
            I64(22),
        ),
        row(
            KILLS,
            "KillData[4].AssistingPlayers[+1].AssistingPlayers",
            I64(14),
        ),
        row(KILLS, "KillData[4].Victim", I64(2)),
        row(KILLS, "KillData", None),
        row(KILLS, "KillData[4].bDidKillTriggerFinisher", Bool(false)),
    ]);
    assert_eq!(values.items.len(), 2);
    assert_eq!(
        values.items[0]
            .assisting_players
            .iter()
            .map(|a| a.net_guid)
            .collect::<Vec<_>>(),
        [22, 42]
    );
    assert!(values.items[1].victim.is_none());
    assert_eq!(values.items[1].triggered_finisher, Some(false));
}

#[test]
fn long_sparse_frames_split_at_repetition_and_at_parent_barriers() {
    let mut rows: Vec<_> = (0..64)
        .rev()
        .map(|i| row(INFO, &format!("RoundInfos[{i}].RoundNumber"), I64(i)))
        .collect();
    rows.extend([
        row(INFO, "RoundInfos[63].RoundNumber", I64(63)),
        row(INFO, "RoundInfos[63].StartOfRoundMoney", I64(0)),
        row(INFO, "RoundInfos", None),
        row(INFO, "RoundInfos[63].EndOfRoundMoney", I64(900)),
        row(INFO, "RoundInfos", None),
        row(INFO, "RoundInfos", None),
    ]);
    let out = round_info_events(&rows);
    assert_eq!(
        (out.items.len(), out.parents_without_elements, out.refused),
        (66, 1, 0)
    );
    assert_eq!(out.items[0].round_number, Some(0));
    assert!(out.items[63].start_of_round_money.is_none());
    assert_eq!(out.items[64].start_of_round_money, Some(0));
    assert!(out.items[65].round_number.is_none());
    assert_eq!(out.items[65].end_of_round_money, Some(900));
}

#[test]
fn an_elimination_list_requires_full_agreement_at_the_same_parent() {
    let fields = [
        row(STATE, "RoundResults[4].RoundNumber", I64(4)),
        row(STATE, "RoundResults[4].WinningTeam", Str("Blue".into())),
        row(STATE, "RoundResults[4].TeamResults[3].TeamNumber", I64(1)),
        row(STATE, "RoundResults[4].TeamResults[2].Future", Bool(true)),
        row(STATE, "RoundResults", None),
    ];
    let mut writes = RoundResultUpdate {
        result: RoundResult {
            round_number: 4,
            winning_team: Some("Blue".into()),
            team_results: Some(vec![TeamRoundResult {
                index: 3,
                team_number: Some(1),
                ..Default::default()
            }]),
            ..Default::default()
        },
        eliminated_teams: Some(vec![EliminatedTeam {
            index: 0,
            component_net_guid: 14,
        }]),
    };
    let get = |at, edit| {
        let obs = Observation {
            route: Route::RoundResults,
            fields: at,
            value: Ok(Value::RoundResults(vec![edit])),
        };
        let batch = ReplayRecords {
            fields: &fields,
            wire_routes: Routes::only(&[Route::RoundResults]),
            wire_values: Some(std::slice::from_ref(&obs)),
            ..Default::default()
        };
        round_result_update(batch, 4).unwrap()
    };
    let simple = round_result_events(&fields);
    assert_eq!(simple.items[0].teams.len(), 1);
    assert!(simple.items[0].eliminated_teams.is_none());
    let exact = get(4..5, writes.clone());
    assert_eq!(exact.items[0].eliminated_teams, writes.eliminated_teams);
    assert_eq!(get(3..5, writes.clone()).refused, 1);
    writes.result.team_results.as_mut().unwrap()[0].team_number = Some(2);
    let rejected = get(4..5, writes);
    assert_eq!(rejected.refused, 1);
    assert!(rejected.items.is_empty());
}

#[test]
fn team_components_require_the_same_outer_actor_and_a_dynamic_identifier() {
    let registry = schema(&Snapshot {
        guids: vec![Guid::new(12, 2, "BlueTeam"), Guid::new(14, 8, "RedTeam")],
        groups: vec![],
    });
    for (guid, expected) in [
        (12, Some(Team::Blue)),
        (14, Option::None),
        (0, Option::None),
        (-1, Option::None),
        (13, Option::None),
    ] {
        let rows = team_economy_events(&[
            row(STATE, "TeamEconomy[3].Index", I64(1)),
            row(STATE, "TeamEconomy[3].ReplicationId", I64(guid)),
            row(STATE, "TeamEconomy[3].LoadoutValue", I64(0)),
        ]);
        assert_eq!(rows.items[0].team(registry.packet_schema()), expected);
        assert_eq!(rows.items[0].loadout_value, Some(0));
    }
}
