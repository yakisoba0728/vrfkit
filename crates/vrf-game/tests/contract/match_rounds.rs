#![forbid(unsafe_code)]

//! Cross-evidence round boundaries, final results and Spike declarations.
use super::{STATE, support::*};
use vrf_game::{MatchError, PlantSite, RoundPhase, SiteSource, Team};
use vrf_records::{FieldRecord, FieldValue};
use vrf_testkit::event::EventKind::*;

fn result(n: u32, outcome: &str, time: u32) -> Vec<FieldRecord> {
    use FieldValue::*;
    let mut out = vec![];
    for (name, value) in [
        ("RoundNumber", I64(n.into())),
        ("RoundResult", Str(outcome.into())),
        ("WinningTeam", Str("Blue".into())),
        ("WinningTeamRole", Str("defender".into())),
        ("TeamResults[1].TeamName", Str("Blue".into())),
        ("TeamResults[1].TeamRole", Str("defender".into())),
    ] {
        let mut row = at(
            field(2, STATE, 0, &format!("RoundResults[{n}].{name}"), 0),
            time,
        );
        row.value = value;
        out.push(row);
    }
    out.push(at(field(2, STATE, 0, "RoundResults", 1_690_573_007), time));
    out
}

#[test]
fn reset_boundaries_activity_and_unplayed_surrender_awards() {
    let events = [
        (219, RoundStarted(2)),
        (99, RoundStarted(1)),
        (160, CharacterUltimateUsed(6)),
        (200, SwitchTeams(1)),
        (300, CharacterUltimateUsed(6)),
    ];
    let mut rows = phase(3, 100);
    rows.push(phase(3, 102).remove(0));
    rows.extend(phase(4, 150));
    rows.extend(phase(5, 170));
    rows.extend(phase(6, 200));
    rows.extend(phase(2, 210));
    rows.push(phase(2, 210).remove(1));
    rows.extend(phase(3, 220));
    rows.extend(phase(201, 221));
    rows.extend(phase(2, 300));
    rows.extend(result(1, "elimination", 310));
    rows.extend(result(2, "surrendered", 320));
    rows.extend(result(3, "surrendered", 320));
    let table = match_history(&events, &rows, &[], false).unwrap().rounds;
    assert_eq!(table.played.len(), 2);
    assert_eq!(table.counts.unstarted_final_rounds, 1);
    assert_eq!(table.counts.unknown_phases, 1);
    assert_eq!(table.counts.repeated_named_rpcs, 1);
    assert_eq!(table.counts.repeated_phases, 1);
    assert_eq!(table.transitions.len(), 9);
    assert_eq!(table.phase_at(221).unwrap().phase, RoundPhase::Unknown(201));
    assert_eq!(table.phase_before(0), None);
    assert_eq!(table.phase_before(2).unwrap().time_ms, 100);
    assert_eq!(table.at(99), None);
    assert_eq!(table.at(209), table.by_number(1));
    assert_eq!(table.at(210), table.by_number(2));
    assert_eq!(table.at(300), None);
    let first = &table.played[0];
    assert_eq!(first.start_ms, Some(100));
    assert_eq!(first.win.as_ref().unwrap().attacker_team(), Some(Team::Red));
    assert_eq!(first.ultimates_used, Some(1));
    assert_eq!(table.played[1].ultimates_used, Some(0));
    assert_eq!(first.switch_events, 1);
    assert_eq!(table.completed().count(), 1);
    assert_eq!(
        table
            .surrender_awards()
            .map(|w| w.round_number)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert_eq!(table.awarded.len(), 1);
    assert_eq!(table.wins(Team::Blue), 3);
    assert_eq!(table.wins(Team::Red), 0);
}

#[test]
fn same_result_retransmissions_keep_sources_and_conflicts_fail() {
    let events = [(100, RoundStarted(1))];
    let mut rows = phase(3, 100);
    rows.extend(result(1, "elimination", 160));
    rows.extend(result(1, "elimination", 200));
    let table = match_history(&events, &rows, &[], false).unwrap().rounds;
    let win = table.results().next().unwrap();
    assert_eq!(win.source.time_ms, 200);
    assert_eq!(win.previous_sources[0].time_ms, 160);
    assert_eq!(table.wins(Team::Blue), 1);
    for invalid in ["time_expired", "unmeasured", "surrendered"] {
        let mut repeated = rows.clone();
        repeated.extend(result(1, invalid, 250));
        assert_eq!(
            match_history(&events, &repeated, &[], false),
            Err(MatchError::Result)
        );
    }
    assert_eq!(
        match_history(&[], &rows, &[], false),
        Err(MatchError::Result)
    );
    let mut skipped = phase(3, 100);
    skipped.pop();
    assert_eq!(
        match_history(&events, &skipped, &[], false),
        Err(MatchError::Phase("ClientRoundStart"))
    );
    assert_eq!(
        match_history(&events, &[phase(3, 100), phase(2, 95)].concat(), &[], false),
        Err(MatchError::OpeningOrder)
    );
}

#[test]
fn duplicate_declarations_and_late_ceremony_classes_are_independent() {
    let ceremony = at(
        reference(
            field(2, STATE, 40, "ChosenCeremonyForRound", 821_289_304),
            6,
        ),
        120,
    );
    let actors = [boundary(
        6,
        "/Game/Examples/Trial.TrialCeremony_C",
        "open",
        150,
    )];
    let mut rows = phase(3, 100);
    rows.push(ceremony.clone());
    let events = [
        (110, RoundStarted(0)),
        (115, RoundStarted(0)),
        (115, RoundStarted(1)),
    ];
    let table = match_history(&events, &rows, &actors, false)
        .unwrap()
        .rounds;
    assert_eq!(table.played[0].round_number(), None);
    assert_eq!(table.counts.repeated_starts, 1);
    assert_eq!(table.played[0].ceremony.as_deref(), Some("TrialCeremony_C"));
    rows.push(ceremony);
    let table = match_history(&[], &rows, &actors, false).unwrap().rounds;
    assert_eq!(table.counts.repeated_ceremonies, 1);
    assert!(table.played[0].ceremony.is_none());
}

const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const CALL: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";
const SITE: &str = "/Game/GameModes/Bomb/BombDestination.BombDestination_C_ClassNetCache";

fn signal(name: &str, time: u32, value: u32) -> FieldRecord {
    let (group, h, crc) = match name {
        "CurrentDefuser" => (BOMB, 19, 199_454_979),
        "CurrentDefuseSection" => (BOMB, 22, 899_085_191),
        "BombDefuseState" => (BOMB, 18, 1_734_112_453),
        "PlantedAtSite" => (BOMB, 16, 1_767_712_565),
        "BombPlantedRPC.PlantSite" => (CALL, 10, 2_721_616_182),
        "BombPlantedRPC.BombPlanter" => (CALL, 10, 2_737_763_130),
        "BombPlantedRPC" => (CALL, 10, 0),
        "BombDefuseStartRPC.Defuser" => (CALL, 4, 1_324_040_165),
        "BombDefuseStopRPC" => (CALL, 5, 0),
        "BombPlantStartRPC.Planter" => (CALL, 12, 3_204_108_415),
        "BombPlantStartRPC.PlantSite" => (CALL, 12, 2_721_616_182),
        _ => unreachable!(),
    };
    let mut f = at(field(12, group, h, name, crc), time);
    f.object_net_guid = (group == CALL).then_some(14);
    if crc == 0 {
        f.compatible_checksum = None;
        f.raw_bits = None;
        return f;
    }
    if name == "CurrentDefuseSection" {
        return int(f, value as i32);
    }
    if matches!(
        name,
        "PlantedAtSite"
            | "BombDefuseState"
            | "BombPlantedRPC.PlantSite"
            | "BombPlantStartRPC.PlantSite"
    ) {
        f.raw_bits = Some(vec![value as u8].into());
        f.value = FieldValue::I64(value.into());
        f.bit_count = 2;
        return f;
    }
    reference(f, value)
}
fn location(x: f64, fx: bool) -> FieldRecord {
    let mut f = if fx {
        field(
            10,
            SITE,
            1,
            "MulticastActivateBombSiteEffects.BombLocation",
            1_543_508_200,
        )
    } else {
        field(12, CALL, 10, "BombPlantedRPC.PlantLocation", 2_873_175_244)
    };
    let coords = [x, 0., 7.5];
    f.object_net_guid = (!fx).then_some(14);
    f.raw_bits = Some(
        coords
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect::<Vec<_>>()
            .into(),
    );
    f.bit_count = 192;
    f.value = FieldValue::Str(vrf_decode::FVector::from(coords).to_string());
    at(f, 200)
}
#[test]
fn omitted_site_is_proved_only_by_a_complete_contiguous_plant() {
    let events = [(200, SpikePlanted)];
    let check = |mut extra: Vec<FieldRecord>| {
        let mut rows = phase(3, 100);
        rows.append(&mut extra);
        match_history(&events, &rows, &[], false).map(|m| m.rounds.played[0].spike.clone())
    };
    let planter = signal("BombPlantedRPC.BombPlanter", 200, 22);
    let pair = vec![location(9., false), planter.clone()];
    assert_eq!(
        check(pair.clone()).unwrap().site,
        Some((PlantSite::A, SiteSource::OmittedDefault))
    );
    for incomplete in [
        vec![planter.clone()],
        vec![location(9., true), planter.clone()],
        vec![
            location(9., false),
            signal("BombPlantedRPC.BombPlanter", 200, 0),
        ],
        vec![
            location(9., false),
            signal("CurrentDefuser", 200, 0),
            planter,
        ],
        [pair, vec![signal("BombPlantedRPC", 200, 0)]].concat(),
    ] {
        assert!(check(incomplete).unwrap().site.is_none());
    }
    assert_eq!(
        check(vec![location(9., false), location(10., true)]),
        Err(MatchError::Location)
    );
    let mut site = signal("PlantedAtSite", 200, 1);
    let rpc = signal("BombPlantedRPC.PlantSite", 200, 1);
    assert_eq!(
        check(vec![site.clone(), rpc.clone()]).unwrap().site,
        Some((PlantSite::B, SiteSource::Both))
    );
    assert_eq!(
        check(vec![
            site.clone(),
            signal("BombPlantedRPC.PlantSite", 200, 2)
        ]),
        Err(MatchError::Site)
    );
    for bad in 0..4 {
        site = signal("PlantedAtSite", 200, 1);
        match bad {
            0 => site.bit_count = 3,
            1 => site.value = FieldValue::I64(2),
            2 => site.object_net_guid = Some(6),
            _ => site.handle += 1,
        }
        assert_eq!(check(vec![site]), Err(MatchError::Field("spike")));
    }
}
#[test]
fn plant_packets_defuse_direction_and_physical_clear_are_preserved() {
    let events = [(200, SpikePlanted), (600, SpikeDefused)];
    let mut rows = phase(3, 100);
    rows.extend([
        signal("BombPlantStartRPC.Planter", 150, 22),
        signal("BombPlantStartRPC.PlantSite", 150, 1),
        signal("BombPlantStartRPC.Planter", 150, 22),
        signal("BombPlantStartRPC.PlantSite", 160, 1),
        signal("CurrentDefuser", 199, 22),
        signal("CurrentDefuseSection", 240, 1),
        signal("BombDefuseStartRPC.Defuser", 300, 20),
        signal("BombDefuseStopRPC", 300, 0),
        signal("BombDefuseStopRPC", 350, 0),
        signal("BombDefuseStartRPC.Defuser", 350, 20),
        signal("BombDefuseStopRPC", 400, 0),
        signal("BombDefuseStartRPC.Defuser", 400, 20),
        signal("BombDefuseStopRPC", 400, 0),
        signal("BombDefuseState", 450, 1),
        signal("BombDefuseState", 450, 1),
        signal("CurrentDefuser", 700, 20),
        signal("CurrentDefuser", 701, 24),
    ]);
    let result = match_history(&events, &rows, &[], false).unwrap();
    let spike = &result.rounds.played[0].spike;
    assert_eq!(
        (spike.plant_attempts, spike.plant_start_calls),
        (Some(2), Some(3))
    );
    assert_eq!(spike.defuse_reached_half, Some(true));
    assert_eq!(spike.defuser_guid, Some(20));
    assert_eq!(result.rounds.counts.recovered_defuse_taps, 3);
    let taps = spike.defuse_evidence.unwrap();
    assert_eq!(
        (
            taps.start_stop,
            taps.stop_start,
            taps.ambiguous,
            taps.defusing_writes
        ),
        (1, 1, 1, 2)
    );
    assert_eq!(spike.defuse_taps, Some(5));
    rows.push(signal("CurrentDefuser", 700, 0));
    let result = match_history(&events, &rows, &[], false).unwrap();
    assert_eq!(result.rounds.played[0].spike.defuser_guid, None);
}
