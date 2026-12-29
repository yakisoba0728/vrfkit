use super::*;

fn sample(roles: &[Role], grant: i64) -> History {
    let mut h = fixture();
    let mut prior = entry(100, 0);
    prior.step.balance.held = Some(3);
    let mut step = entry(200, grant);
    step.cost = Some(4);
    for (i, &role) in roles.iter().enumerate() {
        step.actions.push(i);
        h.actions.push(Action {
            player: 2,
            role,
            time_ms: 150,
            native_event: Some(i as u64),
            witness: at(200, 42),
            last_row: 42,
            indirect: false,
        });
    }
    for role in [Role::Kill, Role::Death] {
        let amount = roles.iter().filter(|&&r| r == role).count() as u32;
        if amount == 0 {
            continue;
        }
        let i = h.pulses.len();
        step.pulses.push(i);
        h.pulses.push(Pulse {
            player: Some(2),
            position: at(200, 46),
            role: Some(role),
            edit: i,
            amount,
            prior_slot: None,
            comparison: Comparison {
                prior: Some(0),
                cost: Some(4),
                candidates: vec![1],
                ..Default::default()
            },
        });
        step.markers.push(i);
        h.markers.push(Marker {
            player: Some(2),
            position: at(200, 44),
            signal: Signal::Statistic {
                role,
                value: amount as i32,
                previous: None,
            },
        });
    }
    h.steps.extend([prior, step]);
    h
}

#[test]
fn two_actions_need_two_distinct_witnesses_and_one_stat_per_role() {
    let mut h = sample(&[Role::Death, Role::Kill], 2);
    h.steps[1].pulses.reverse();
    let d = h.reward_detail(1).unwrap();
    assert!(matches!(d.pattern, RewardPattern::KillAndDeath { .. }));
    assert!(d.initial_stat);
    assert_eq!(h.reward_details().count(), 1);
    assert!(h.gate(&h.steps[1]).is_none());
    h.actions[0].native_event = Some(1);
    assert!(h.reward_detail(1).is_none());
    h.actions[0].native_event = Some(0);
    h.steps[1].markers.pop();
    assert!(h.reward_detail(1).is_none());
    assert!(h.reward_detail(2).is_none());
}

#[test]
fn partial_cap_requires_concordant_cost_and_one_point_of_headroom() {
    let mut h = sample(&[Role::Kill, Role::Kill], 1);
    assert!(matches!(
        h.reward_detail(1).unwrap().pattern,
        RewardPattern::DoubleKillAtCap { .. }
    ));
    assert!(h.gate(&h.steps[1]).is_none());
    h.steps[0].step.balance.held = Some(2);
    assert!(h.reward_detail(1).is_none());
    h.steps[0].step.balance.held = Some(3);
    h.pulses[0].comparison.cost = None;
    assert!(h.reward_detail(1).is_none());
    h.pulses[0].comparison.cost = Some(4);
    h.pulses[0].comparison.candidates.insert(0, 0);
    assert!(h.reward_detail(1).is_none());
}

fn late() -> History {
    let mut h = sample(&[Role::Kill], 1);
    h.steps[1].pulses.clear();
    let p = &mut h.pulses[0];
    p.position = at(1200, 60);
    p.comparison = Comparison {
        prior: Some(1),
        ..Default::default()
    };
    h
}

#[test]
fn later_edit_requires_physical_order_and_one_immediate_prior_step() {
    let mut h = late();
    assert!(matches!(
        h.reward_detail(1).unwrap().pattern,
        RewardPattern::LateEdit { delay_ms: 1000, .. }
    ));
    assert!(h.gate(&h.steps[1]).is_none());
    for (ms, row) in [(1201, 60), (1200, 40), (200, 60)] {
        h.pulses[0].position = at(ms, row);
        assert!(h.reward_detail(1).is_none());
    }
    h.pulses[0].position = at(1200, 60);
    h.pulses[0].comparison.prior = Some(0);
    assert!(h.reward_detail(1).is_none());
}

#[test]
fn delayed_edit_rejects_competition_and_repeated_slot_values() {
    let mut h = late();
    h.pulses.push(h.pulses[0].clone());
    assert!(h.reward_detail(1).is_none());
    h.pulses.pop();
    h.pulses[0].comparison.candidates.push(2);
    assert!(h.reward_detail(1).is_none());
    h.pulses[0].comparison.candidates.clear();
    h.pulses[0].prior_slot = Some(rewards::SlotWitness {
        position: at(100, 2),
        slot: 1,
        first_row: 1,
    });
    assert!(h.reward_detail(1).is_none());
}

#[test]
fn one_point_of_room_never_selects_a_winner_between_equal_claims() {
    let mut h = sample(&[Role::Kill, Role::Death], 1);
    for p in &mut h.pulses {
        p.comparison.first = Some(1);
        p.comparison.delay_ms = Some(0);
    }
    assert_eq!(h.matching_pulses(1).count(), 2);
    assert_eq!(h.matching_pulses(0).count(), 0);
    assert_eq!(h.matching_pulses(usize::MAX).count(), 0);
    assert!(matches!(
        h.reward_detail(1).unwrap().pattern,
        RewardPattern::KillAndDeathAtCap { .. }
    ));
    assert!(h.gate(&h.steps[1]).is_none());
    h.pulses[0].comparison.cost = Some(5);
    assert!(h.reward_detail(1).is_none());
    h.pickups.push(Pickup {
        receipt: 0,
        comparison: h.pulses[1].comparison.clone(),
    });
    assert_eq!(h.matching_pickups(1).count(), 1);
    assert_eq!(h.matching_pickups(0).count(), 0);
}
