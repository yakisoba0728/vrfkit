//! Synthetic evidence at clock, ambiguity, declaration and lifetime boundaries.

use super::*;
use crate::gameplay::{ActorReference, PHASE_FIELD, PHASE_GROUP, records::KILL_DATA_GROUP};
use crate::groups::BOMB_GAME_STATE;
use crate::{ActorRecord, FieldRecord, FieldValue};

fn field(name: &str, time_ms: u32, value: FieldValue) -> FieldRecord {
    FieldRecord {
        field_name: Some(name.into()),
        actor_net_guid: 22,
        object_net_guid: None,
        packet_id: 7,
        channel_index: 2,
        time_ms,
        group_path: BOMB_GAME_STATE.into(),
        compatible_checksum: None,
        handle: 0,
        bit_count: 0,
        raw_bits: None,
        value,
    }
}

fn phase(builder: &mut rounds::Builder, byte: u8, time: u32, calls: usize) {
    let mut phase = field(PHASE_FIELD, time, FieldValue::I64(byte.into()));
    phase.group_path = PHASE_GROUP.into();
    phase.handle = 23;
    phase.bit_count = 8;
    phase.raw_bits = Some(vec![byte].into());
    phase.compatible_checksum = Some(3_954_716_686);
    builder
        .field(&phase, PHASE_FIELD, None, u64::from(time))
        .unwrap();
    for _ in 0..calls {
        let (name, handle) = match byte {
            2 => ("ClientResetRound", 13),
            3 => ("ClientRoundStart", 1),
            4 => ("ClientBuyPhaseEnd", 0),
            6 => ("Multicast Side Switch Event", 2),
            _ => panic!("phase has no confirmation"),
        };
        let mut rpc = field(name, time, FieldValue::None);
        rpc.group_path = PHASE_GROUP.into();
        rpc.handle = handle;
        builder
            .field(&rpc, name, None, u64::from(time) + 1)
            .unwrap();
    }
}

fn start(time_ms: u32, round_number: u32) -> RoundStart {
    RoundStart {
        time_ms,
        round_number,
        event_row_ordinal: u64::from(round_number) + 2,
    }
}

fn result(number: u32, outcome: &str) -> Vec<FieldRecord> {
    let mut rows = Vec::new();
    let mut member = |name: &str, value| {
        rows.push(field(&format!("RoundResults[{number}].{name}"), 110, value));
    };
    member("RoundNumber", FieldValue::I64(number.into()));
    for (name, value) in [
        ("RoundResult", outcome),
        ("WinningTeam", "Blue"),
        ("WinningTeamRole", "defender"),
        ("TeamResults[1].TeamName", "Blue"),
        ("TeamResults[1].TeamRole", "defender"),
    ] {
        member(name, FieldValue::Str(value.to_owned()));
    }
    let mut parent = field("RoundResults", 110, FieldValue::None);
    parent.compatible_checksum = Some(1_690_573_007);
    rows.push(parent);
    rows
}

fn apply_results(b: &mut rounds::Builder, items: &[FieldRecord]) -> Result<(), MatchError> {
    b.results(
        items.last().unwrap(),
        crate::gameplay::round_result_events(items),
    )
}

#[test]
fn intervals_use_reset_and_first_phase_and_end_before_an_unstarted_reset() {
    let mut b = rounds::Builder::default();
    for (byte, time, calls) in [
        (3, 101, 1),
        (3, 102, 0),
        (4, 115, 1),
        (5, 120, 0),
        (6, 121, 1),
        (2, 122, 2),
        (3, 130, 1),
        (250, 135, 0),
        (2, 140, 1),
    ] {
        phase(&mut b, byte, time, calls);
    }
    b.starts.extend([start(129, 9), start(100, 8)]);
    apply_results(&mut b, &result(9, "surrendered")).unwrap();
    apply_results(&mut b, &result(8, "elimination")).unwrap();
    apply_results(&mut b, &result(10, "surrendered")).unwrap();
    b.activity(119, false);
    b.activity(121, true);
    b.activity(140, false);
    let table = b.finish().unwrap();
    assert_eq!(table.played.len(), 2);
    assert_eq!(table.counts.unstarted_final_rounds, 1);
    assert_eq!(table.counts.unknown_phases, 1);
    assert_eq!(table.counts.repeated_phases, 1);
    assert_eq!(table.counts.repeated_named_rpcs, 1);
    assert_eq!(table.transitions.len(), 9);
    assert_eq!(table.phase_at(100), None);
    assert_eq!(table.phase_before(101), None);
    assert_eq!(table.phase_before(103).unwrap().time_ms, 102);
    assert_eq!(table.phase_at(135).unwrap().phase.wire_value(), 250);
    assert_eq!(table.phase_at(140).unwrap().phase.wire_value(), 2);
    assert_eq!(table.by_number(8), table.played.first());
    assert_eq!(table.by_number(10), None);
    assert!(table.at(100).is_none());
    let first = table.at(101).unwrap();
    assert_eq!(first.round_number(), Some(8));
    assert_eq!(first.start_ms, Some(101));
    assert_eq!(first.post_round_ms, Some(120));
    assert_eq!(first.buy_end_ms, Some(115));
    assert_eq!(first.side_switch_ms, Some(121));
    assert_eq!(first.switch_events, 1);
    assert_eq!(first.ultimates_used, Some(1));
    assert_eq!(first.win.as_ref().unwrap().attacker_team(), Some(Team::Red));
    assert_eq!(table.at(121).unwrap().round_number(), Some(8));
    assert_eq!(table.at(122).unwrap().round_number(), Some(9));
    assert_eq!(table.at(139).unwrap().ultimates_used, Some(0));
    assert!(table.at(140).is_none());
    assert_eq!(table.awarded.len(), 1);
    assert_eq!(table.awarded[0].round_number, 10);
    assert_eq!(
        table
            .completed()
            .map(PlayedRound::round_number)
            .collect::<Vec<_>>(),
        [Some(8)]
    );
    assert_eq!(
        table
            .surrender_awards()
            .map(|r| r.round_number)
            .collect::<Vec<_>>(),
        [9, 10]
    );
    assert_eq!(table.results().count(), 3);
    assert_eq!(table.wins(Team::Blue), 3);
    assert_eq!(table.wins(Team::Red), 0);
}

#[test]
fn round_corroboration_checks_each_nonempty_list_without_filling_missing_teams() {
    for (first, second, ok) in [
        (None, None, true),
        (None, Some(("Blue", "defender")), true),
        (Some(("Red", "attacker")), Some(("Blue", "defender")), true),
        (
            Some(("Blue", "defender")),
            Some(("Blue", "defender")),
            false,
        ),
        (
            Some(("Green", "attacker")),
            Some(("Blue", "defender")),
            false,
        ),
        (Some(("Red", "any")), Some(("Blue", "defender")), false),
        (Some(("Red", "defender")), Some(("Blue", "defender")), false),
        (Some(("Red", "attacker")), None, false),
    ] {
        let mut rows = result(0, "elimination");
        rows.drain(4..6);
        let parent = rows.pop().unwrap();
        let mut count = 0;
        for (i, team) in [first, second].into_iter().enumerate() {
            if let Some((name, role)) = team {
                count += 1;
                for (key, value) in [("TeamName", name), ("TeamRole", role)] {
                    rows.push(field(
                        &format!("RoundResults[0].TeamResults[{i}].{key}"),
                        110,
                        FieldValue::Str(value.into()),
                    ));
                }
            }
        }
        rows.push(parent);
        let raw = crate::gameplay::round_result_events(&rows);
        assert_eq!(raw.items[0].teams.len(), count);
        let mut b = rounds::Builder::default();
        apply_results(&mut b, &result(0, "elimination")).unwrap();
        let outcome = apply_results(&mut b, &rows);
        assert_eq!(outcome.is_ok(), ok, "{first:?} {second:?}");
        if !ok {
            assert_eq!(outcome, Err(MatchError::Result));
        }
    }
}

#[test]
fn a_valid_two_sided_winner_requires_a_playing_role_and_a_measured_outcome() {
    for label in ["invalid", "round_outcome_count", "cheat", "elimination"] {
        let mut rows = result(0, label);
        rows.drain(4..6);
        let wire = crate::gameplay::round_result_events(&rows);
        assert_eq!(wire.items[0].result.as_deref(), Some(label));
        for role in ["defender", "none", "free_for_all", "any", "role_count"] {
            rows[3].value = FieldValue::Str(role.to_owned());
            let mut b = rounds::Builder::default();
            phase(&mut b, 3, 100, 1);
            b.starts.push(start(100, 0));
            let res = apply_results(&mut b, &rows);
            if label == "elimination" && role == "defender" {
                res.unwrap();
                let table = b.finish().unwrap();
                assert_eq!(table.completed().count(), 1);
                assert_eq!(table.wins(Team::Blue), 1);
            } else {
                assert_eq!(res, Err(MatchError::Result), "{label} {role}");
            }
        }
    }
}

#[test]
fn expanded_round_codes_must_agree_with_both_sides() {
    let mut rows = result(0, "time_expired");
    let parent = rows.pop().unwrap();
    for (key, value) in [
        ("WinningTeamMode", FieldValue::I64(1)),
        ("TeamResults[0].TeamName", FieldValue::Str("Red".into())),
        (
            "TeamResults[0].TeamRole",
            FieldValue::Str("attacker".into()),
        ),
        ("TeamResults[0].TeamNumber", FieldValue::I64(2)),
        ("TeamResults[0].TeamOutcome", FieldValue::I64(2)),
        ("TeamResults[1].TeamNumber", FieldValue::I64(1)),
        ("TeamResults[1].TeamOutcome", FieldValue::I64(1)),
    ] {
        rows.push(field(&format!("RoundResults[0].{key}"), 110, value));
    }
    rows.push(parent);
    apply_results(&mut rounds::Builder::default(), &rows).unwrap();
    for (index, value) in [(6, 0), (6, 2), (9, 1), (10, 1), (11, 2), (12, 2), (12, 7)] {
        let mut bad = rows.clone();
        bad[index].value = FieldValue::I64(value);
        assert_eq!(
            apply_results(&mut rounds::Builder::default(), &bad),
            Err(MatchError::Result),
            "{index} {value}"
        );
    }
}

#[test]
fn retransmitted_results_count_once_and_a_conflict_cannot_replace_them() {
    let mut b = rounds::Builder::default();
    phase(&mut b, 3, 100, 1);
    b.starts.push(start(100, 0));
    let mut rows = result(0, "elimination");
    rows.drain(4..6);
    for time in [110, 111, 113] {
        for row in &mut rows {
            row.time_ms = time;
        }
        apply_results(&mut b, &rows).unwrap();
    }
    for (i, value) in [(1, "time_expired"), (2, "Red"), (3, "attacker")] {
        let mut changed = rows.clone();
        changed[i].value = FieldValue::Str(value.into());
        assert_eq!(apply_results(&mut b, &changed), Err(MatchError::Result));
    }
    let table = b.finish().unwrap();
    assert_eq!(table.wins(Team::Blue), 1);
    let win = table.results().next().unwrap();
    assert_eq!(win.source.time_ms, 113);
    assert!(
        win.previous_sources
            .iter()
            .map(|s| s.time_ms)
            .eq([110, 111])
    );
}

#[test]
fn ambiguous_starts_and_ambiguous_ceremonies_stay_unset() {
    let mut b = rounds::Builder::default();
    phase(&mut b, 2, 10, 1);
    phase(&mut b, 3, 11, 1);
    b.starts
        .extend([start(9, 3), start(10, 4), start(10, 5), start(12, 6)]);
    for _ in 0..3 {
        let mut row = field("ChosenCeremonyForRound", 17, FieldValue::I64(18));
        row.compatible_checksum = Some(821_289_304);
        row.bit_count = 8;
        row.raw_bits = Some(vec![36].into());
        b.field(&row, "ChosenCeremonyForRound", None, 3).unwrap();
    }
    let table = b.finish().unwrap();
    assert_eq!(table.counts.unplaced_starts, 1);
    assert_eq!(table.counts.repeated_starts, 1);
    assert_eq!(table.counts.repeated_ceremonies, 1);
    assert!(table.played[0].round_number().is_none());
    assert!(table.played[0].ceremony.is_none());
    assert_eq!(table.played[0].ultimates_used, None);
}

#[test]
fn missing_confirmation_bad_open_order_and_unmatched_results_are_rejected() {
    let mut b = rounds::Builder::default();
    phase(&mut b, 3, 0, 0);
    assert_eq!(b.finish(), Err(MatchError::Phase("ClientRoundStart")));
    let mut b = rounds::Builder::default();
    phase(&mut b, 2, 13, 1);
    phase(&mut b, 2, 12, 1);
    assert_eq!(b.finish(), Err(MatchError::OpeningOrder));
    let mut b = rounds::Builder::default();
    apply_results(&mut b, &result(5, "defuse")).unwrap();
    assert_eq!(b.finish(), Err(MatchError::Result));
    for i in [0, 1, 2, 3, 4, 5, 6] {
        let mut items = result(1, "elimination");
        items[i].value = FieldValue::Str("Blue".into());
        match i {
            2 => items[i].value = FieldValue::Str("other".into()),
            4 => items[i].value = FieldValue::Str("Red".into()),
            5 => items[i].value = FieldValue::Str("attacker".into()),
            6 => items[i].compatible_checksum = None,
            _ => {}
        }
        assert_eq!(
            apply_results(&mut rounds::Builder::default(), &items),
            Err(MatchError::Result),
            "index {i}"
        );
    }
}

const CALL: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";
const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
fn spike_row(name: &str, time: u32, value: u8) -> FieldRecord {
    let (group, h, crc, width) = match name {
        "BombPlantedRPC.PlantSite" => (CALL, 10, Some(2_721_616_182), 2),
        "BombPlantedRPC.BombPlanter" => (CALL, 10, Some(2_737_763_130), 8),
        "BombPlantedRPC" => (CALL, 10, None, 0),
        "BombPlantStartRPC.Planter" => (CALL, 12, Some(3_204_108_415), 8),
        "BombPlantStartRPC.PlantSite" => (CALL, 12, Some(2_721_616_182), 2),
        "BombDefuseStartRPC.Defuser" => (CALL, 4, Some(1_324_040_165), 8),
        "BombDefuseStopRPC" => (CALL, 5, None, 0),
        "PlantedAtSite" => (BOMB, 16, Some(1_767_712_565), 2),
        "BombDefuseState" => (BOMB, 18, Some(1_734_112_453), 2),
        "CurrentDefuser" => (BOMB, 19, Some(199_454_979), 8),
        "CurrentDefuseSection" => (BOMB, 22, Some(899_085_191), 32),
        _ => unreachable!(),
    };
    let mut row = field(name, time, FieldValue::I64(value.into()));
    row.group_path = group.into();
    row.object_net_guid = (group == CALL).then_some(8);
    row.compatible_checksum = crc;
    row.handle = h;
    row.bit_count = width;
    row.raw_bits = Some(
        match width {
            0 => {
                row.value = FieldValue::None;
                Vec::new()
            }
            2 => vec![value],
            8 => vec![value * 2],
            32 => u32::from(value).to_le_bytes().to_vec(),
            _ => unreachable!(),
        }
        .into(),
    );
    row
}

fn location(effects: bool, x: f64) -> FieldRecord {
    let (name, group, h, crc) = if effects {
        (
            "MulticastActivateBombSiteEffects.BombLocation",
            "/Game/GameModes/Bomb/BombDestination.BombDestination_C_ClassNetCache",
            1,
            1_543_508_200,
        )
    } else {
        ("BombPlantedRPC.PlantLocation", CALL, 10, 2_873_175_244)
    };
    let mut row = field(name, 10, FieldValue::Str(format!("({x},0,0)")));
    row.group_path = group.into();
    row.object_net_guid = (!effects).then_some(8);
    row.handle = h;
    row.compatible_checksum = Some(crc);
    row.bit_count = 192;
    row.raw_bits = Some(
        [x, 0.0, 0.0]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect(),
    );
    row
}

fn apply(builder: &mut spike::Builder, row: FieldRecord) -> Result<(), MatchError> {
    builder.field(&row, row.field_name.as_deref().unwrap(), None)
}

fn settle(b: spike::Builder) -> Result<(Spike, RoundCounts), MatchError> {
    let mut rounds = [PlayedRound::default()];
    let mut counts = RoundCounts::default();
    b.finish(&mut rounds, &mut counts)?;
    let [round] = rounds;
    Ok((round.spike, counts))
}

#[test]
fn spike_defaults_need_a_complete_call_and_agreeing_sources() {
    for truncated in [false, true] {
        let mut b = spike::Builder::default();
        b.planted(10);
        let row = location(false, 12.5);
        apply(&mut b, row.clone()).unwrap();
        let name = "BombPlantedRPC.BombPlanter";
        b.field(&spike_row(name, 10, 18), name, Some(&row)).unwrap();
        apply(&mut b, location(true, 12.5)).unwrap();
        if truncated {
            apply(&mut b, spike_row("BombPlantedRPC", 10, 0)).unwrap();
        }
        let (s, counts) = settle(b).unwrap();
        assert_eq!(
            s.site,
            (!truncated).then_some((PlantSite::A, SiteSource::OmittedDefault))
        );
        assert_eq!(s.location, Some([12.5, 0.0, 0.0]));
        assert_eq!(s.planter_guid, Some(18));
        assert_eq!(counts.truncated_plant_calls, u64::from(truncated));
    }
    let mut b = spike::Builder::default();
    apply(&mut b, location(true, 1.0)).unwrap();
    apply(&mut b, location(false, 2.0)).unwrap();
    assert_eq!(settle(b), Err(MatchError::Location));
    for value in [1, 2] {
        let mut b = spike::Builder::default();
        apply(&mut b, spike_row("PlantedAtSite", 10, value)).unwrap();
        apply(&mut b, spike_row("BombPlantedRPC.PlantSite", 10, 2)).unwrap();
        if value == 1 {
            assert_eq!(settle(b), Err(MatchError::Site));
        } else {
            assert_eq!(
                settle(b).unwrap().0.site,
                Some((PlantSite::C, SiteSource::Both))
            );
        }
    }
}

#[test]
fn scalar_width_raw_mismatch_and_wrong_scope_cannot_supply_a_site() {
    for variant in 0..7 {
        let mut r = spike_row("PlantedAtSite", 9, 1);
        match variant {
            0 => r.actor_net_guid = 0,
            1 => r.object_net_guid = Some(1),
            2 => r.compatible_checksum = None,
            3 => r.handle += 1,
            4 => r.value = FieldValue::I64(2),
            5 => r.bit_count = 8,
            _ => r.raw_bits = Some(vec![5].into()),
        }
        assert!(apply(&mut spike::Builder::default(), r).is_err());
    }
    for x in [f64::NAN, f64::INFINITY] {
        assert!(apply(&mut spike::Builder::default(), location(false, x)).is_err());
    }
    let mut b = spike::Builder::default();
    for _ in 0..3 {
        b.exploded(9);
        apply(&mut b, spike_row("PlantedAtSite", 10, 1)).unwrap();
    }
    let (spike, c) = settle(b).unwrap();
    assert!(spike.explode_ms.is_none() && spike.site.is_none());
    assert_eq!(c.repeated_spike_values, 2);
}

#[test]
fn defuser_uses_inclusive_plant_and_slack_clocks_and_the_last_physical_clear() {
    let defuser = |plant: Option<u32>, end: u32, writes: &[(u32, u8)]| {
        let mut b = spike::Builder::default();
        if let Some(t) = plant {
            b.planted(t);
        }
        b.defused(end);
        for &(t, who) in writes {
            apply(&mut b, spike_row("CurrentDefuser", t, who)).unwrap();
        }
        settle(b).unwrap().0.defuser_guid
    };
    for (writes, expected) in [
        (&[(9, 20)][..], None),
        (&[(10, 20)], Some(20)),
        (&[(10, 20), (19, 0)], None),
        (&[(18, 20), (18, 12)], Some(12)),
        (&[(18, 20), (18, 0)], None),
        (&[(18, 20), (120, 0), (121, 22)], None),
        (&[(120, 20), (121, 12), (50, 0)], Some(20)),
        (&[(121, 20)], None),
    ] {
        assert_eq!(defuser(Some(10), 20, writes), expected, "{writes:?}");
    }
    assert_eq!(defuser(None, 20, &[(9, 20)]), Some(20));
    assert_eq!(defuser(None, u32::MAX, &[(u32::MAX, 12)]), Some(12));
}

#[test]
fn defuse_taps_match_same_component_and_keep_latest_write_through_slack() {
    let mut b = spike::Builder::default();
    b.planted(10);
    b.defused(25);
    for (t, who) in [(125, 15), (126, 17), (20, 11), (125, 0), (125, 16)] {
        apply(&mut b, spike_row("CurrentDefuser", t, who)).unwrap();
    }
    for t in [11, 12, 13, 14] {
        apply(&mut b, spike_row("BombDefuseStartRPC.Defuser", t, 11)).unwrap();
        let mut stop = spike_row("BombDefuseStopRPC", t, 0);
        if t == 11 {
            stop.object_net_guid = Some(12);
        }
        if t == 12 {
            apply(&mut b, spike_row("BombDefuseStartRPC.Defuser", t, 11)).unwrap();
        }
        apply(&mut b, stop).unwrap();
    }
    apply(&mut b, spike_row("BombDefuseState", 13, 1)).unwrap();
    apply(&mut b, spike_row("CurrentDefuseSection", 18, 1)).unwrap();
    for t in [1, 1, 4] {
        apply(&mut b, spike_row("BombPlantStartRPC.Planter", t, 18)).unwrap();
    }
    let (s, c) = settle(b).unwrap();
    assert_eq!(s.plant_attempts, Some(2));
    assert_eq!(s.plant_start_calls, Some(3));
    assert_eq!(s.defuse_taps, Some(2));
    assert_eq!(c.recovered_defuse_taps, 1);
    assert_eq!(s.defuse_reached_half, Some(true));
    assert_eq!(s.defuser_guid, Some(16));
}

#[test]
fn plant_starts_use_contiguous_parameters_and_preserve_the_packet_count() {
    let planter = spike_row("BombPlantStartRPC.Planter", 12, 18);
    let site = spike_row("BombPlantStartRPC.PlantSite", 12, 1);
    for i in 0..4 {
        let mut tail = site.clone();
        match i {
            0 => tail.object_net_guid = Some(12),
            1 => tail.actor_net_guid += 2,
            2 => tail.channel_index += 1,
            _ => (),
        }
        let rows = [planter.clone(), site.clone(), planter.clone(), tail];
        let mut b = spike::Builder::default();
        for (index, row) in rows.iter().enumerate() {
            b.field(
                row,
                row.field_name.as_deref().unwrap(),
                rows[..index].last(),
            )
            .unwrap();
        }
        let (s, _) = settle(b).unwrap();
        assert_eq!(s.plant_attempts, Some(1));
        assert_eq!(s.plant_start_calls, Some(if i == 3 { 2 } else { 3 }));
    }
}

#[test]
fn defuse_pair_direction_and_ambiguity_remain_visible() {
    let mut b = spike::Builder::default();
    b.planted(1);
    for (time, order) in [
        (2, "AB"),
        (3, "BA"),
        (4, "BAB"),
        (5, "BBA"),
        (6, "AB"),
        (7, "AB"),
    ] {
        for token in order.chars() {
            let mut row = if token == 'A' {
                spike_row(
                    "BombDefuseStartRPC.Defuser",
                    time,
                    if time == 6 { 0 } else { 14 },
                )
            } else {
                spike_row("BombDefuseStopRPC", time, 0)
            };
            if time == 7 && token == 'B' {
                row.channel_index += 1;
            }
            apply(&mut b, row).unwrap();
        }
    }
    apply(&mut b, spike_row("BombDefuseState", 8, 1)).unwrap();
    let (s, c) = settle(b).unwrap();
    let e = s.defuse_evidence.unwrap();
    assert_eq!(
        (e.defusing_writes, e.start_stop, e.stop_start, e.ambiguous),
        (1, 1, 1, 2)
    );
    assert_eq!(c.recovered_defuse_taps, 4);
    assert_eq!(s.defuse_taps, Some(5));
    for id in [None, Some(0), Some(1), Some(22)] {
        let mut row = spike_row("BombDefuseStopRPC", 1, 0);
        row.object_net_guid = id;
        assert!(apply(&mut spike::Builder::default(), row).is_err());
    }
}

#[test]
fn an_unrelated_location_or_a_null_planter_never_establishes_a_default_site() {
    for change in 0..7 {
        let mut b = spike::Builder::default();
        let mut planter = spike_row("BombPlantedRPC.BombPlanter", 10, 18);
        match change {
            0 => planter.time_ms += 1,
            1 => planter.packet_id += 1,
            2 => planter.channel_index += 1,
            3 => planter.actor_net_guid += 2,
            4 => planter.object_net_guid = Some(12),
            5 => planter = spike_row("BombPlantedRPC.BombPlanter", 10, 0),
            _ => {}
        }
        let row = location(false, 1.0);
        apply(&mut b, row.clone()).unwrap();
        b.field(
            &planter,
            "BombPlantedRPC.BombPlanter",
            (change != 6).then_some(&row),
        )
        .unwrap();
        assert_eq!(settle(b).unwrap().0.site, None, "change {change}");
    }
}

const CHARACTER: &str = "/Game/Characters/Test.Test_C";
const KILLER: ActorReference = ActorReference { net_guid: 20 };
const VICTIM: ActorReference = ActorReference { net_guid: 22 };

fn actor(pawn: ActorReference, event: &'static str, time_ms: u32) -> ActorRecord {
    crate::gameplay::tests::lifecycle(pawn.net_guid, CHARACTER, event, time_ms)
}

fn mapping(pawn: ActorReference, time: u32, state: u8) -> FieldRecord {
    let mut row = field("PlayerState", time, FieldValue::I64(state.into()));
    row.actor_net_guid = pawn.net_guid;
    row.group_path = CHARACTER.into();
    row.compatible_checksum = Some(3_964_024_390);
    row.handle = 14;
    row.bit_count = 8;
    row.raw_bits = Some(vec![state * 2].into());
    row
}

fn kill(index: usize, time: u32, revision: bool) -> Vec<FieldRecord> {
    use FieldValue::{Bool, F64, I64, Str};
    let mut rows = vec![];
    let mut add = |name: &str, value| {
        let mut row = field(&format!("KillData[{index}].{name}"), time, value);
        row.actor_net_guid = 10;
        row.object_net_guid = Some(6);
        row.group_path = KILL_DATA_GROUP.into();
        rows.push(row);
    };
    if !revision {
        add("Victim", I64(12));
        add("KillingEquippableClass", I64(4));
        add("WeaponTheme", Str("Theme".into()));
        add("DamageType", I64(34));
        add("DamageTaken", F64(150.0));
        add("DamageRegion", I64(1));
        add("GameTimeElapsed", F64(7.0));
        add("RoundTimestamp", F64(2.0));
        add("RoundNumber", I64(1));
    }
    add("bDidKillTriggerFinisher", Bool(revision));
    let mut parent = rows[0].clone();
    parent.field_name = Some("KillData".into());
    parent.value = FieldValue::None;
    parent.handle = 2;
    parent.compatible_checksum = Some(1_493_759_848);
    rows.push(parent);
    rows
}

fn mapped() -> ledger::Builder {
    let mut b = ledger::Builder::default();
    for (ord, pawn, state) in [(0, KILLER, 10), (1, VICTIM, 12)] {
        b.actor(&actor(pawn, "open", 1), ord).unwrap();
        b.mapping(&mapping(pawn, 1, state), ord + 2).unwrap();
    }
    b
}

#[test]
fn exact_clock_edges_and_finisher_revisions_retain_both_evidence_streams() {
    for (time, update, expected) in [
        (30, 30, Some(0)),
        (30, 80, Some(50)),
        (30, 81, None),
        (30, 29, None),
        (u32::MAX - 1, u32::MAX, Some(1)),
        (u32::MAX, 20, None),
    ] {
        let mut b = mapped();
        b.death(7, time, KILLER, VICTIM);
        b.kills(&kill(3, update, false), 80).unwrap();
        b.kills(&kill(3, update, true), 82).unwrap();
        let book = b.finish(&[start(2, 1)], true).unwrap();
        assert_eq!(book.matched(), usize::from(expected.is_some()));
        assert_eq!(book.unmatched().count(), usize::from(expected.is_none()));
        assert_eq!(book.kill_data_parents, 2);
        assert_eq!(
            book.deaths[0].corroboration,
            expected.map_or(KillMatch::NoCandidate, |lag| KillMatch::Matched {
                observation_index: 0,
                replication_lag_ms: lag
            })
        );
        assert_eq!(book.observations[0].matched_death, expected.map(|_| 0));
        let revision = &book.observations[1];
        assert_eq!(revision.parent_row_ordinal, 82);
        assert_eq!(revision.revises, Some(0));
        assert_eq!(revision.matched_death, None);
        assert_eq!(revision.candidate_deaths, 0);
        assert_eq!(revision.update.triggered_finisher, Some(true));
    }
}

#[test]
fn matching_requires_mutual_uniqueness_without_greedy_consumption() {
    for (deaths, updates) in [(1, 2), (2, 1), (2, 2)] {
        let mut b = mapped();
        for i in 0..deaths {
            b.death(i, 100, KILLER, VICTIM);
        }
        for i in 0..updates {
            b.kills(&kill(i, 121, false), 50).unwrap();
        }
        let book = b.finish(&[start(1, 1)], true).unwrap();
        assert_eq!(book.matched(), 0);
        assert_eq!(book.unmatched().count(), updates);
        for d in &book.deaths {
            assert_eq!(
                d.corroboration,
                KillMatch::Ambiguous {
                    candidates: updates
                }
            );
        }
        for o in &book.observations {
            assert_eq!(o.candidate_deaths, deaths as usize);
        }
    }
}

#[test]
fn a_player_cannot_own_itself_as_its_kill_data_component() {
    let mut rows = kill(0, 7, false);
    mapped().kills(&rows, 46).unwrap();
    for row in &mut rows {
        row.object_net_guid = Some(row.actor_net_guid);
    }
    assert_eq!(mapped().kills(&rows, 46), Err(MatchError::KillData));
}

#[test]
fn a_character_cannot_supply_itself_as_its_player_state() {
    let mut b = mapped();
    b.mapping(&mapping(KILLER, 3, 0), 4).unwrap();
    b.death(7, 4, KILLER, VICTIM);
    let book = b.finish(&[], false).unwrap();
    assert_eq!(
        book.deaths[0].killer.status,
        IdentityStatus::NullPlayerState
    );
    let bad = mapping(KILLER, 3, KILLER.net_guid as u8);
    assert_eq!(
        mapped().mapping(&bad, 4),
        Err(MatchError::Field("character PlayerState"))
    );
}

#[test]
fn refuse_invalid_components_nonfinite_values_and_incomplete_updates() {
    let invalid = Err(MatchError::KillData);
    let mut b = mapped();
    assert_eq!(b.kills(&kill(0, 7, true), 46), invalid);
    let rows = kill(1, 9, false);
    for i in 0..rows.len() - 1 {
        let mut partial = rows.clone();
        partial.remove(i);
        assert_eq!(mapped().kills(&partial, 42), invalid);
    }
    for change in 0..9 {
        let mut b = mapped();
        b.kills(&rows, 42).unwrap();
        let mut bad = kill(2, 9, false);
        match change {
            0 => bad[4].value = FieldValue::F64(f64::NAN),
            1 => bad[6].value = FieldValue::F64(f64::INFINITY),
            2 => bad[7].value = FieldValue::F64(f64::NEG_INFINITY),
            3 => bad.last_mut().unwrap().compatible_checksum = None,
            4 => bad.last_mut().unwrap().handle += 1,
            5 => bad.last_mut().unwrap().object_net_guid = Some(0),
            6 => bad.iter_mut().for_each(|r| r.actor_net_guid += 2),
            7 => bad = rows.clone(),
            _ => bad[0].value = FieldValue::I64(-1),
        }
        assert_eq!(b.kills(&bad, 54), invalid, "change {change}");
    }
    let mut b = mapped();
    b.kills(&rows, 42).unwrap();
    assert_eq!(b.finish(&[], false), Err(MatchError::KillData));
}

#[test]
fn identity_is_time_local_across_dormancy_close_and_reuse() {
    use IdentityStatus::*;
    let mut b = mapped();
    for (i, event, time) in [
        (2, "dormant", 4),
        (3, "open", 5),
        (4, "close", 6),
        (5, "open", 8),
    ] {
        b.actor(&actor(KILLER, event, time), i).unwrap();
    }
    for (ordinal, stamp, state) in [
        (10, 3, 14),
        (11, 3, 14),
        (12, 9, 16),
        (13, 9, 18),
        (14, 11, 0),
    ] {
        b.mapping(&mapping(KILLER, stamp, state), ordinal).unwrap();
    }
    let mut later = mapping(KILLER, 13, 18);
    later.value = FieldValue::None;
    b.mapping(&later, 15).unwrap();
    for time in 0..=14 {
        b.death(time.into(), time, KILLER, VICTIM);
    }
    let result = b
        .finish(&[start(2, 1), start(2, 2), start(6, 4)], false)
        .unwrap();
    assert_eq!(result.actor_wakes, 1);
    let d = &result.deaths;
    assert_eq!(d[1].round, DeathRound::NoPriorRound);
    assert_eq!(d[2].round, DeathRound::Boundary);
    assert_eq!(d[3].round, DeathRound::Ambiguous);
    assert_eq!(d[7].round, DeathRound::Resolved(start(6, 4)));
    assert_eq!(
        d.iter().map(|d| d.killer.status).collect::<Vec<_>>(),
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
            UntypedPlayerState,
        ]
    );
    assert_eq!(d[2].killer.player_state_net_guid, Some(10));
    assert_eq!(d[4].killer.player_state_net_guid, Some(14));
    assert_eq!(d[5].killer.actor_open_row, Some(0));
    assert_eq!(&*d[5].killer.mapping_field_rows, &[10, 11]);
    assert_eq!(d[10].killer.actor_open_row, Some(5));
    assert_eq!(d[12].killer.mapping_time_ms, Some(11));
    assert_eq!(d[14].killer.mapping_packet_id, Some(7));
}

#[test]
fn malformed_lifetimes_and_mapping_mutations_do_not_misattribute_deaths() {
    use IdentityStatus::*;
    for (i, expected) in [
        AmbiguousActorLifecycle,
        AmbiguousActorLifecycle,
        LifecycleTimeRegression,
        NonCharacterActor,
        NoPriorPlayerState,
        AmbiguousActorLifecycle,
    ]
    .into_iter()
    .enumerate()
    {
        let mut b = mapped();
        let mut open = actor(KILLER, "open", 4);
        match i {
            0 => {
                b.actor(&actor(KILLER, "dormant", 2), 3).unwrap();
                open.class_path = Some("/Game/Characters/Other".into());
            }
            1 => open.time_ms = 1,
            2 => open.time_ms = 0,
            _ => {
                let closed = if i == 5 { 4 } else { 2 };
                b.actor(&actor(KILLER, "close", closed), 3).unwrap();
                if i == 3 {
                    open.class_path = None;
                }
            }
        }
        b.actor(&open, 4).unwrap();
        b.death(6, 5, KILLER, ActorReference { net_guid: 0 });
        let book = b.finish(&[], false).unwrap();
        assert_eq!(book.deaths[0].killer.status, expected, "iteration {i}");
        assert_eq!(book.deaths[0].victim.status, NullReference);
    }
    for i in 0..5 {
        let mut r = mapping(KILLER, 3, 18);
        match i {
            0 => r.actor_net_guid = 0,
            1 => r.handle += 1,
            2 => r.compatible_checksum = None,
            3 => r.raw_bits = None,
            _ => r.value = FieldValue::I64(2),
        }
        assert_eq!(
            mapped().mapping(&r, 3),
            Err(MatchError::Field("character PlayerState"))
        );
    }
}

#[test]
fn adjacent_array_changes_keep_their_own_parent_and_source() {
    let mut rows = kill(0, 10, true);
    rows.extend(kill(1, 10, true));
    let part = |f: &[FieldRecord]| parent(f, f.len() - 1, "KillData").len();
    assert_eq!(part(&rows), 2);
    for change in 0..7 {
        let mut rows = rows.clone();
        match change {
            0 => rows[2].time_ms += 1,
            1 => rows[2].packet_id += 1,
            2 => rows[2].actor_net_guid += 2,
            3 => rows[2].object_net_guid = None,
            4 => rows[2].channel_index += 1,
            5 => rows[2].field_name = Some("KillDataNext[1].Victim".into()),
            _ => rows[2].group_path = "other".into(),
        }
        assert_eq!(part(&rows), 1);
    }
}

#[test]
fn an_unexpanded_assist_array_does_not_become_a_kill_with_no_assists() {
    let mut rows = kill(1, 11, false);
    let mut assists = rows[0].clone();
    assists.field_name = Some("KillData[1].AssistingPlayers".into());
    assists.handle = 6;
    assists.value = FieldValue::None;
    assists.raw_bits = Some(vec![2, 2, 16, 16, 12, 0, 0].into());
    assists.bit_count = 56;
    rows.insert(3, assists.clone());
    assert_eq!(mapped().kills(&rows, 65), Err(MatchError::KillData));
    assists.handle = 7;
    assists.field_name = Some("KillData[1].AssistingPlayers[0].AssistingPlayers".into());
    assists.value = FieldValue::I64(6);
    assists.raw_bits = Some(vec![12].into());
    assists.bit_count = 8;
    rows.insert(4, assists);
    let mut b = mapped();
    b.kills(&rows, 66).unwrap();
    let book = b.finish(&[], true).unwrap();
    assert_eq!(
        book.observations[0].update.assisting_players,
        [ActorReference { net_guid: 6 }]
    );
}

#[test]
fn different_killers_are_context_only_and_require_the_same_victim_round_and_delay() {
    let mut b = mapped();
    for (i, t) in [151, 100, 99, 150, 110].into_iter().enumerate() {
        b.death(i as u64, t, KILLER, VICTIM);
    }
    b.death(5, 148, KILLER, KILLER);
    b.death(6, 148, ActorReference { net_guid: 0 }, VICTIM);
    let mut rows = kill(1, 150, false);
    rows.iter_mut().for_each(|r| r.actor_net_guid = 28);
    b.kills(&rows, 115).unwrap();
    let book = b
        .finish(&[start(2, 1), start(109, 2), start(126, 1)], true)
        .unwrap();
    assert_eq!(book.matched(), 0);
    let row = book.unmatched().next().unwrap();
    assert_eq!(
        book.different_killers(row)
            .map(|d| d.event_row_ordinal)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(
        book.deaths[1].killer.actor_class.as_deref(),
        Some(CHARACTER)
    );
}

mod reward_ledger {
    use super::*;
    use crate::groups::{BOMB_PLAYER_STATE, OWNER_EXCLUSIVE_PLAYER_INFO};
    use crate::wire::{Observation, RewardWrite, Route, RouteCounts, TrackedRewards, Value};
    use vrf_testkit::{BitWrite, BitWriter};

    fn owner(group: &str, actor: u32, reference: u32) -> FieldRecord {
        let (raw, bits) = BitWriter::new().int_packed(reference).finish();
        let mut row = field("Owner", 42, FieldValue::I64(reference.into()));
        row.handle = 11;
        row.compatible_checksum = Some(1_022_089_157);
        row.actor_net_guid = actor;
        row.group_path = group.into();
        row.bit_count = bits;
        row.raw_bits = Some(raw.into());
        row
    }

    fn observed(count: u64) -> RouteCounts {
        RouteCounts {
            observed: count,
            decoded: count,
            ..RouteCounts::default()
        }
    }

    fn delta(capacity: u8, writes: Vec<RewardWrite>) -> Observation {
        Observation {
            fields: 0..1,
            route: Route::TrackedRewards,
            value: Ok(Value::TrackedRewards(TrackedRewards {
                capacity,
                trailing_zero: capacity == 1 && writes.is_empty(),
                writes,
            })),
        }
    }

    fn info(actor: u32) -> FieldRecord {
        let mut row = field("TrackedRewards", 24, FieldValue::None);
        row.actor_net_guid = actor;
        row.group_path = OWNER_EXCLUSIVE_PLAYER_INFO.into();
        row
    }

    fn named(index: u8, name: &str) -> RewardWrite {
        RewardWrite {
            index,
            name: Some(name.into()),
            ..RewardWrite::default()
        }
    }

    #[test]
    fn rename_inherits_unwritten_values_and_truncation_clears_them() {
        let mut b = rewards::Builder::default();
        let mut a = named(1, "A");
        a.words[1] = Some([7; 4]);
        a.instances = Some(3);
        a.source = Some(1);
        a.grant_strategy = Some(1);
        let mut change = RewardWrite {
            index: 1,
            instances: Some(4),
            ..RewardWrite::default()
        };
        change.words[4] = Some([0; 4]);
        let mut rename = named(1, "B");
        rename.source = Some(0);
        let mut later_packet = info(2);
        later_packet.packet_id += 1;
        let mut earlier = info(2);
        earlier.time_ms -= 1;
        // Actor groups follow input order even when their writes regress in time.
        for (ordinal, actor, update) in [
            (2, info(2), delta(3, vec![change])),
            (3, info(1), delta(1, vec![named(0, "Other")])),
            (4, later_packet.clone(), delta(0, vec![])),
            (5, earlier, delta(3, vec![a])),
            (6, info(2), delta(3, vec![rename])),
            (7, later_packet, delta(2, vec![named(1, "C")])),
        ] {
            b.observe(&[actor], &[update], ordinal).unwrap();
        }
        b.owner(&owner(OWNER_EXCLUSIVE_PLAYER_INFO, 2, 80)).unwrap();
        b.owner(&owner(BOMB_PLAYER_STATE, 10, 80)).unwrap();
        let ledger = b.finish(&observed(6)).unwrap();
        assert_eq!((ledger.info_actors, ledger.linked_actors), (2, 1));
        assert_eq!(ledger.unobserved_slots_truncated, 2);
        let [a, b, c, other] = &ledger.lives[..] else {
            panic!()
        };
        assert_eq!(a.info_net_guid, 2);
        assert_eq!(a.player_state_net_guid, Some(10));
        assert_eq!(a.first.parent_row_ordinal, 5);
        assert_eq!(a.last.parent_row_ordinal, 2);
        assert_eq!(a.end, RewardEnd::Renamed(b.first));
        assert_eq!(a.values.name.as_deref(), Some("A"));
        assert_eq!(a.values.source, Some(1));
        assert_eq!(b.first, b.last);
        assert_eq!(b.first.parent_row_ordinal, 6);
        assert!(matches!(b.end, RewardEnd::Truncated(p) if p.parent_row_ordinal == 4));
        assert_eq!(b.values.name.as_deref(), Some("B"));
        assert_eq!(b.values.words[1], Some([7; 4]));
        assert_eq!(b.values.words[4], Some([0; 4]));
        assert_eq!(b.values.instances, Some(4));
        assert_eq!(b.values.source, Some(0));
        assert_eq!(b.values.grant_strategy, Some(1));
        assert_eq!(c.values, named(1, "C"));
        assert_eq!(c.end, RewardEnd::Open);
        assert_eq!(other.info_net_guid, 1);
        assert_eq!(other.player_state_net_guid, None);
    }

    #[test]
    fn owner_evidence_requires_exactly_one_distinct_state() {
        for (pairs, expected) in [
            (vec![], None),
            (vec![(10, 0)], None),
            (vec![(2, 8)], None),
            (vec![(10, 12)], None),
            (vec![(10, 8), (10, 8), (10, 9)], Some(10)),
            (vec![(10, 8), (12, 8), (10, 8), (14, 9)], None),
            (vec![(10, 8), (12, 9)], None),
        ] {
            let mut b = rewards::Builder::default();
            for reference in [0, 8, 9] {
                b.owner(&owner(OWNER_EXCLUSIVE_PLAYER_INFO, 2, reference))
                    .unwrap();
            }
            for (actor, reference) in pairs {
                b.owner(&owner(BOMB_PLAYER_STATE, actor, reference))
                    .unwrap();
            }
            b.owner(&owner("/Game/Observer", 90, 8)).unwrap();
            b.observe(&[info(2)], &[delta(1, vec![named(0, "A")])], 8)
                .unwrap();
            let result = b.finish(&observed(1)).unwrap();
            assert_eq!(result.lives[0].player_state_net_guid, expected);
        }
    }

    #[test]
    fn neither_reward_actor_can_certify_itself() {
        for group in [OWNER_EXCLUSIVE_PLAYER_INFO, BOMB_PLAYER_STATE] {
            let mut b = rewards::Builder::default();
            assert_eq!(
                b.owner(&owner(group, 128, 128)),
                Err(MatchError::Field("Owner"))
            );
            b.owner(&owner(group, 128, 0)).unwrap();
            b.owner(&owner(group, 128, 144)).unwrap();
        }
    }

    #[test]
    fn strict_reward_links_require_all_controllers_and_unique_reverse_claims() {
        for (owners, states, expected) in [
            (vec![(2, 8), (2, 0)], vec![(10, 8)], Some(10)),
            (vec![(2, 8), (2, 12)], vec![(10, 8), (10, 12)], Some(10)),
            (vec![(2, 8), (2, 12)], vec![(10, 8)], None),
            (vec![(2, 8), (4, 8)], vec![(10, 8)], None),
            (
                vec![(2, 8), (4, 12), (4, 14)],
                vec![(10, 8), (10, 12)],
                None,
            ),
            (
                vec![(2, 8), (4, 12)],
                vec![(10, 8), (10, 12), (16, 12)],
                None,
            ),
        ] {
            let mut b = rewards::Builder::default();
            for (actor, controller) in owners {
                b.owner(&owner(OWNER_EXCLUSIVE_PLAYER_INFO, actor, controller))
                    .unwrap();
            }
            for (actor, controller) in states {
                b.owner(&owner(BOMB_PLAYER_STATE, actor, controller))
                    .unwrap();
            }
            b.observe(&[info(2)], &[delta(1, vec![named(0, "A")])], 1)
                .unwrap();
            let ledger = b.finish(&observed(1)).unwrap();
            assert_eq!(ledger.linked_actors, 1);
            assert_eq!(ledger.lives[0].player_state_net_guid, Some(10));
            assert_eq!(ledger.verified_player_state(2), expected);
            assert_eq!(ledger.verified_player_state(4), None);
            assert!(ledger.verified_links().eq(expected.map(|state| (2, state))));
        }
    }

    #[test]
    fn refused_or_unattributed_updates_cannot_publish_partial_lives() {
        let mut b = rewards::Builder::default();
        for i in 0..6 {
            let mut bad = owner(BOMB_PLAYER_STATE, 4, 128);
            match i {
                0 => bad.actor_net_guid = 0,
                1 => bad.object_net_guid = Some(8),
                2 => bad.handle += 1,
                3 => bad.compatible_checksum = None,
                4 => bad.value = FieldValue::I64(129),
                _ => bad.bit_count -= 1,
            }
            assert_eq!(b.owner(&bad), Err(MatchError::Field("Owner")));
        }
        for i in 0..6 {
            let mut bad = delta(0, vec![]);
            let mut row = info(2);
            match i {
                0 => bad.fields = 1..2,
                1 => bad.value = Err(crate::wire::Error::Declaration),
                2 => row.object_net_guid = Some(4),
                3 => row.actor_net_guid = 0,
                4 => row.group_path = "Unrelated".into(),
                _ => row.field_name = None,
            }
            assert_eq!(b.observe(&[row], &[bad], 0), Err(MatchError::Rewards));
        }
        assert_eq!(b.finish(&observed(1)), Err(MatchError::Incomplete));
        let mut b = rewards::Builder::default();
        b.observe(&[info(2)], &[delta(1, vec![named(1, "A")])], 0)
            .unwrap();
        assert_eq!(b.finish(&observed(1)), Err(MatchError::Rewards));
    }
}

#[test]
fn match_builder_forwards_branch_coverage_to_the_embedded_roster() {
    let mut meta = vrf_container::parse_preamble(&vrf_testkit::replay_preamble()).unwrap();
    for (branch, supported) in [("12.10", false), ("13.11", true), ("china-13.11", true)] {
        meta.header.replay_version.branch = format!("++Ares-Core+release-{branch}");
        let mut builder = MatchBuilder::default();
        builder.observe(&ReplayEvent::Metadata(&meta)).unwrap();
        let roster = builder.roster.finish().unwrap();
        assert_eq!(roster.team_coverage.supported, supported, "{branch}");
    }
}

#[test]
fn eliminated_team_may_be_the_winner_and_requires_both_declarations_and_the_game_outer() {
    use crate::ReplayRecords;
    use crate::gameplay::{
        round_result_update,
        tests::{batch, group},
    };
    use crate::wire::{Capture, Error, Routes, Value};
    use vrf_schema::{NetGuidCache, NetworkGuid};
    use vrf_testkit::{BitWrite, BitWriter};

    let mut fields = result(0, "detonate");
    fields.drain(4..6);
    let parent = fields.len() - 1;
    let signatures = [
        (81, "RoundResults", 1_690_573_007),
        (82, "WinningTeam", 1_483_079_871),
        (83, "WinningTeamRole", 1_956_960_439),
        (84, "RoundResult", 933_158_172),
        (85, "EliminatedTeams", 2_026_293_610),
        (86, "EliminatedTeams", 2_200_299_280),
    ];
    let (raw, bits) = BitWriter::new()
        .int_packed(1)
        .int_packed(1)
        .int_packed(83)
        .int_packed(105)
        .bit(false)
        .i32(5)
        .bytes(b"Blue")
        .u8(0)
        .i32(0)
        .int_packed(84)
        .int_packed(3)
        .bits(2, 3)
        .int_packed(85)
        .int_packed(4)
        .bits(2, 4)
        .int_packed(86)
        .int_packed(56)
        .int_packed(1)
        .int_packed(1)
        .int_packed(87)
        .int_packed(8)
        .int_packed(42)
        .int_packed(0)
        .int_packed(0)
        .int_packed(0)
        .int_packed(0)
        .finish();
    fields[parent].handle = 81;
    fields[parent].raw_bits = Some(raw.into());
    fields[parent].bit_count = bits;
    let routes = Routes::only(&[Route::RoundResults]);
    for (n, outer) in [(5, 22), (6, 20), (6, 22)] {
        let mut cache = NetGuidCache::new();
        group(&mut cache, 1, BOMB_GAME_STATE, &signatures[..n]);
        cache
            .set_net_guid_path(42, "BlueTeam", Some(NetworkGuid(outer)))
            .unwrap();
        let mut capture = Capture::new("++Ares-Core+release-13.08", routes);
        capture.block(&cache, &fields);
        let records = ReplayRecords {
            fields: &fields,
            wire_routes: routes,
            wire_values: Some(&capture.rows),
            ..batch(&[], &[])
        };
        assert!(records.wire_at(parent - 1).is_none());
        assert!(records.wire_at(parent + 1).is_none());
        assert!(round_result_update(records, 0).is_none());
        let observation = records.wire_at(parent).unwrap();
        let rows = round_result_update(records, parent).unwrap();
        if n != 6 || outer != 22 {
            assert_eq!(observation.value, Err(Error::Declaration));
            assert!(rows.items.is_empty());
            assert_eq!(rows.refused, 1);
            continue;
        }
        assert!(matches!(&observation.value, Ok(Value::RoundResults(_))));
        assert_eq!(
            rows.items[0].eliminated_teams.as_ref().unwrap()[0].component_net_guid,
            42
        );
        let mut altered = fields.clone();
        altered[2].value = FieldValue::Str("Red".to_owned());
        assert_eq!(
            round_result_update(
                ReplayRecords {
                    fields: &altered,
                    ..records
                },
                parent
            )
            .unwrap()
            .refused,
            1
        );
        let mut b = rounds::Builder::default();
        phase(&mut b, 3, 1, 1);
        b.starts.push(start(1, 0));
        b.results(&fields[parent], rows).unwrap();
        let game = b.finish().unwrap();
        let win = game.results().next().unwrap();
        assert_eq!(win.winning_team, Team::Blue);
        assert_eq!(
            win.eliminated_teams.as_ref().unwrap()[0].component_net_guid,
            42
        );
    }
}

#[test]
fn legacy_team_pointer_uses_the_registered_game_outer_and_keeps_the_old_label() {
    use vrf_schema::{NetGuidCache, NetworkGuid};
    let rows = [field(
        "TeamEconomy[1].ReplicationId",
        45,
        FieldValue::I64(64),
    )];
    let event = crate::gameplay::team_economy_events(&rows)
        .items
        .pop()
        .unwrap();
    assert_eq!(event.replication_id, Some(64));
    assert_eq!(event.team_component_net_guid(), Some(64));
    let mut cache = NetGuidCache::new();
    assert_eq!(event.team(crate::PacketSchema(&cache)), None);
    for (name, outer, expected) in [
        ("BlueTeam", 22, Some(Team::Blue)),
        ("RedTeam", 22, Some(Team::Red)),
        ("RedTeam", 20, None),
        ("Red", 22, None),
    ] {
        cache
            .set_net_guid_path(64, name, Some(NetworkGuid(outer)))
            .unwrap();
        assert_eq!(event.team(crate::PacketSchema(&cache)), expected);
    }
}
