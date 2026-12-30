#![forbid(unsafe_code)]

//! Pin the evidence behind projections as well as the final JSON.
use vrf_synth_suite::generate;
use vrfkit::gameplay::{self, KillMatch, abilities, blinds, economy, health, review};

#[test]
fn death_evidence_requires_one_candidate_in_both_directions() {
    use KillMatch::{Ambiguous, Matched, NoCandidate};

    for case in ["duel", "lag"] {
        let ledger = gameplay::read(&generate(case)).unwrap().value.ledger;
        assert_eq!(ledger.deaths.len(), if case == "duel" { 2 } else { 5 });
        assert_eq!(ledger.observations.len(), ledger.deaths.len());
        for (i, death) in ledger.deaths.iter().enumerate() {
            let want = match i {
                0 | 1 => Matched {
                    observation_index: i,
                    replication_lag_ms: i as u32 * 50,
                },
                _ => NoCandidate,
            };
            assert_eq!(death.corroboration, want);
            let observation = &ledger.observations[i];
            assert_eq!(observation.matched_death, (i < 2).then_some(i));
            let lag = i64::from(observation.update.source.time_ms) - i64::from(death.time_ms);
            assert_eq!(lag, [0, 50, 51, -50, -51][i]);
        }
    }

    let repeated = gameplay::read(&generate("reuse")).unwrap().value.ledger;
    assert_eq!((repeated.deaths.len(), repeated.matched()), (7, 0));
    assert_eq!(repeated.observations[0].candidate_deaths, 2);
    assert_eq!(repeated.observations[0].matched_death, None);
    for (i, death) in repeated.deaths.iter().enumerate() {
        assert_eq!(
            death.corroboration,
            if i < 2 {
                Ambiguous { candidates: 1 }
            } else {
                NoCandidate
            }
        );
    }

    let input = generate("s2");
    let ledger = gameplay::read(&input).unwrap().value.ledger;
    assert_eq!((ledger.deaths.len(), ledger.observations.len()), (11, 12));
    let paired: Vec<_> = ledger
        .observations
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((i, row.matched_death?)))
        .collect();
    assert_eq!(paired, [(5, 5), (6, 6), (7, 7)]);
    assert_eq!(ledger.observations[8].revises, Some(7));
    assert_eq!(ledger.deaths[10].corroboration, Ambiguous { candidates: 2 });
    for row in &ledger.observations[10..] {
        assert_eq!((row.candidate_deaths, row.matched_death), (1, None));
    }
    let health = health::read(&input).unwrap().value;
    assert_eq!((health.calls().len(), health.assists().len()), (18, 6));
    assert_eq!(health.coverage.rejected_calls, 0);
    assert_eq!(health.coverage.compared_amounts, 12);
    assert_eq!(health.coverage.different_amounts, 0);
}

#[test]
fn control_evidence_and_projectile_chronology_remain_visible_in_review() {
    let read = |case| {
        let selection = review::Selection {
            lineage: true,
            contacts: true,
            ..Default::default()
        };
        vrf_engine::ReplayReader::new(selection.options())
            .project(&generate(case), review::Builder::new(selection))
            .unwrap()
            .value
    };
    let lineage = read("s2").lineage.unwrap();
    let scout = lineage.for_actor(60).unwrap();
    assert_eq!(scout.player(), Some(20));
    let source = scout.observations[0].primary.body;
    assert_eq!(
        (source.character_net_guid, source.player_state_net_guid),
        (40, 20)
    );
    let proof = &scout.first_control().unwrap().proof;
    assert_eq!(proof.pawn_net_guid, 60);
    assert_eq!(proof.shared_owner.controller_net_guid, 4);

    let review = read("s5");
    let lineage = review.lineage.unwrap();
    for (actor, start, end) in [(88, 8000, 9400), (90, 9300, 10750), (92, 8500, 10000)] {
        let life = &lineage.for_actor(actor).unwrap().lifetime;
        assert_eq!((life.start_ms, life.end_ms), (start, Some(end)));
    }
    let contacts = review.contacts.unwrap();
    let flight = |actor| {
        contacts
            .movement
            .iter()
            .filter(|row| row.at.source.actor_net_guid == actor)
            .map(|row| (row.at.source.time_ms, row.location[0], row.velocity[0]))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        flight(88),
        [
            (8000, 0., 1000.),
            (8100, 100., 1000.),
            (8200, 200., 1000.),
            (8300, 300., 1000.)
        ]
    );
    assert!(
        contacts
            .stops
            .iter()
            .any(|row| (row.at.source.actor_net_guid, row.at.source.time_ms) == (88, 8300))
    );
    assert_eq!(
        flight(92),
        [
            (8500, 0., 800.),
            (8750, 200., 800.),
            (9000, 400., -800.),
            (9250, 200., -800.),
            (9500, 0., 0.)
        ]
    );
}

#[test]
fn spike_custody_retains_same_clock_writes_but_refuses_an_ambiguous_lookup() {
    let game = gameplay::read(&generate("s3")).unwrap().value;
    let custody = &game.custody;
    let intervals = &custody.intervals;
    assert_eq!(intervals.len(), 4);
    assert!(intervals[0].ordered_in_hand());
    assert_eq!(
        (intervals[1].from_ms, intervals[1].to_ms),
        (44100, Some(44100))
    );
    assert!(intervals[1].packet_id < intervals[2].packet_id);
    let times = [44099, 44100, 44101, 45000, 46011, 44100];
    assert_eq!(
        times.map(|ms| custody
            .carrier_at(ms)?
            .holder
            .carrier()
            .map(|c| c.player_state_net_guid)),
        [Some(20), None, Some(22), None, Some(20), None]
    );
    let spike = &game.rounds.played[0].spike;
    assert_eq!(
        (spike.plant_ms, spike.defuse_ms),
        (Some(48000), Some(57500))
    );
    assert_eq!(
        (spike.plant_attempts, spike.defuse_taps),
        (Some(2), Some(2))
    );
    assert_eq!(spike.defuse_reached_half, Some(true));
    assert_eq!(game.rounds.played[1].spike.plant_ms, None);
}

#[test]
fn the_side_switch_and_the_paired_grant_are_different_money_boundaries() {
    use economy::{Credit, Reset};
    let bytes = generate("s4");
    let economy = economy::read(&bytes).unwrap().value;
    let mut side_changes = Vec::new();
    let mut grants = Vec::new();
    for row in economy.writes().filter(|row| row.reset.is_some()) {
        let dest = match row.reset {
            Some(Reset::PairedGrant) => &mut grants,
            Some(Reset::SideSwitch) => &mut side_changes,
            _ => panic!("unexpected credit reset"),
        };
        dest.push((row.source.time_ms, row.credit, row.value));
    }
    assert_eq!(side_changes, [(6000, Credit::Money, 800); 2]);
    assert_eq!(
        grants,
        [
            (10500, Credit::StartOfRoundMoney, 0),
            (10500, Credit::TotalMoneyGranted, 5000)
        ]
    );
    assert_eq!(
        [1149, 1150, 5000, 6000, 10500, 11150, 5999]
            .map(|ms| economy.balance_at(20, ms).map(|row| row.value)),
        [
            None,
            Some(800),
            Some(3800),
            Some(800),
            Some(800),
            Some(5000),
            Some(3800)
        ]
    );
    let rewards = gameplay::read(&bytes).unwrap().value.rewards.unwrap();
    assert_eq!((rewards.windows, rewards.lives.len()), (2, 1));
    assert_eq!(rewards.verified_player_state(8), Some(20));
}

#[test]
fn simultaneous_casts_and_blind_refreshes_keep_distinct_histories() {
    let bytes = generate("s5");
    let abilities = abilities::read(&bytes).unwrap().value;
    assert_eq!(abilities.casts().len(), 2);
    assert_eq!(abilities.frames().len(), 2);
    assert_eq!(abilities.updates().len(), 2);
    assert!(abilities.updates()[1].frames.is_empty());
    for (frame, x) in abilities.frames().iter().zip([20., 25.]) {
        assert_eq!(frame.source.unwrap().player_state_net_guid, 20);
        assert_eq!(frame.values.cast_time.value, 0.25);
        assert_eq!(frame.values.location.value.x, x);
    }

    let blinds = blinds::read(&bytes).unwrap().value;
    assert_eq!(blinds.lifetimes().len(), 6);
    assert_eq!(blinds.lifetimes()[5].inherited_from, Some(4));
    assert!(
        blinds
            .updates()
            .iter()
            .map(|row| row.slots.len())
            .eq([1, 2, 3, 4, 0, 1, 1, 1, 0])
    );
    for (ms, range) in [
        (2999, 0..0),
        (3000, 0..1),
        (3375, 0..4),
        (4500, 0..0),
        (6094, 5..6),
        (7600, 0..0),
        (6093, 4..5),
        (3374, 0..3),
    ] {
        assert!(
            blinds
                .active_at(ms)
                .map(|row| row.values.blind_id)
                .eq(range),
            "clock {ms}"
        );
    }
}
