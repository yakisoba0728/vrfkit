use super::*;
use crate::gameplay::{
    combat::{Flag, Region},
    scores::example_hit,
};

fn start() -> RoundStart {
    RoundStart {
        event_row_ordinal: 1,
        time_ms: 10,
        round_number: 2,
    }
}

fn hit(row: u64, time: u32, player: u32) -> Hit {
    let mut h = example_hit(10, 30., 0, row);
    h.position.source.time_ms = time;
    h.position.source.packet_id = time;
    h.damage.damager_player_state = player;
    h
}

fn sample() -> FallEvidence {
    let h = hit(500, 100, 2);
    let (first, last) = h.call_bounds().unwrap();
    FallEvidence {
        death: 3,
        first,
        last,
        causer: 0,
        base: true,
        victim_respawn: 1,
        dealt: 33.,
        taken: 30.,
        latest: Vec::new(),
        reports: Vec::new(),
    }
}

fn regional(direction: Direction, row: u64) -> Region {
    Region {
        direction,
        damage_index: 1,
        region_index: 2,
        damage_type: Some((row, 5)),
        icon: None,
        region: Some((row + 1, 1)),
        hits: Some((row + 2, 1)),
        damage: Some((row + 3, 33.)),
        hits_change: Some(1),
        damage_change: Some(33.),
        wall: None,
        armor: None,
        kill: Some(Flag {
            row: row + 4,
            rising: false,
            flag_only: false,
        }),
    }
}

fn report() -> FallReport {
    let mut parent = hit(600, 100, 2).position;
    parent.source.packet_id = 101;
    let pair = Interaction {
        round_index: 2,
        report_index: 1,
        interaction_index: 0,
        round_number: Some(2),
        participant_row: Some(590),
        participant: Some(10),
        dealt: None,
        received: None,
        assist_type: None,
        killer: None,
        regions: vec![
            regional(Direction::Received, 591),
            regional(Direction::Dealt, 596),
        ],
    };
    FallReport { parent, pair }
}

#[test]
fn compare_self_changes_with_each_amount_and_keep_rising_flags_independent() {
    let mut e = sample();
    assert_eq!(e.regional_amounts(), None);
    e.reports.push(report());
    let pair = e.regional_amounts().unwrap();
    assert!(pair.both_equal(e.dealt));
    assert!(!pair.both_equal(e.taken));
    assert!(!pair.dealt_kill && !pair.received_kill);
    e.reports[0].pair.regions[1].kill.as_mut().unwrap().rising = true;
    let second = e.regional_amounts().unwrap();
    assert!(second.dealt_kill && !second.received_kill);
    e.reports[0].pair.regions[1].damage_change = Some(30.);
    assert!(!e.regional_amounts().unwrap().both_equal(e.taken));
}

#[test]
fn ambiguity_is_counted_before_the_amounts_or_flags_are_examined() {
    for case in 0..9 {
        let mut e = sample();
        let mut s = report();
        let r = &mut s.pair.regions;
        match case {
            0 => e.reports.push(report()),
            1 => s.parent.source.packet_id = 100,
            2 => s.parent.source.time_ms = 101,
            3 => s.parent.field_row_ordinal = e.last.field_row_ordinal,
            4 => r[0].hits_change = None,
            5 => r[0].hits_change = Some(2),
            6 => r[0].damage_change = Some(f64::NAN),
            7 => r[1].direction = Direction::Received,
            _ => {
                r.push(regional(Direction::Dealt, 603));
                r[2].hits_change = None;
            }
        }
        e.reports.push(s);
        assert!(e.regional_amounts().is_none(), "case {case}");
    }
}

#[test]
fn keep_ties_at_the_latest_millisecond_without_selecting_the_credited_player() {
    let mut e = sample();
    let earlier = [
        hit(20, 20, 8),
        hit(80, 40, 4),
        hit(120, 40, 4),
        hit(160, 40, 2),
    ];
    let current = hit(500, 100, 2);
    e.latest = latest(&earlier[..3], &current, start());
    assert_eq!(e.latest.len(), 2);
    assert_eq!(e.latest_player(), Some(4));
    e.latest = latest(&earlier, &current, start());
    assert_eq!(e.latest.len(), 3);
    assert_eq!(e.latest_player(), None);
    assert_eq!(e.latest[2].first.field_row_ordinal, 160);
    assert_eq!(e.latest[2].last.field_row_ordinal, 189);
}

#[test]
fn previous_damage_needs_order_a_prior_round_start_and_the_same_body_and_life() {
    let current = hit(500, 100, 2);
    for case in 0..13 {
        let mut h = hit(100, 50, 2);
        match case {
            0 => h.victim_player_state = 12,
            1 => h.position.source.actor_net_guid = 214,
            2 => h.damage.victim_respawn_number += 1,
            3 => h.fields.end = 501,
            4 => h.position.source.packet_id = 100,
            5 => h.position.source.time_ms = 100,
            6 => h.position.source.time_ms = 10,
            7 => h.damage.damager_player_state = 0,
            8 => h.damage.damager_player_state = 10,
            9 => h.damage.damage_taken = 0.,
            10 => h.damage.damage_dealt = 0.,
            11 => h.victim_spawn = None,
            _ => h.damage.damager_player_state = 3,
        }
        assert!(latest(&[h], &current, start()).is_empty(), "case {case}");
    }
}
