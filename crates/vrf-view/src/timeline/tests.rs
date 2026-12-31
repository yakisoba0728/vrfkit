#![forbid(unsafe_code)]

use super::*;

fn render(rounds: Vec<PlayedRound>) -> Result<Timeline, ViewError> {
    let mut game = RoundTable::default();
    game.played.extend(rounds);
    let mut timeline = Timeline::default();
    timeline.rounds(&game, &Players::fixture(), 85, 1000)?;
    Ok(timeline)
}

#[test]
fn intervals_are_half_open_and_ignore_phase_reversals_without_filling_gaps() {
    let first = PlayedRound {
        reset_ms: Some(100),
        start_ms: Some(110),
        buy_end_ms: Some(190),
        post_round_ms: Some(180),
        ..PlayedRound::default()
    };
    let second = PlayedRound {
        reset_ms: Some(300),
        start_ms: Some(250),
        buy_end_ms: Some(1000),
        ..PlayedRound::default()
    };
    let out = render(vec![first, second]).unwrap();
    assert_eq!(out.rounds[0].live, Some(190));
    assert_eq!(out.rounds[0].post, None);
    assert_eq!(out.rounds[1].live, None);
    assert_eq!(out.diagnostics["invalidPhaseOrder"], 2);
    assert_eq!(out.round_index(99), None);
    assert_eq!(out.round_index(100), Some(0));
    assert_eq!(out.round_index(249), Some(0));
    assert_eq!(out.round_index(250), Some(1));
    assert_eq!(out.round_index(1000), None);
}

#[test]
fn reversed_clocks_are_ambiguous_and_the_last_millisecond_is_representable() {
    let round = |open_ms| PlayedRound {
        open_ms,
        ..PlayedRound::default()
    };
    for clock in [7, 8] {
        assert!(matches!(
            render(vec![round(8), round(clock)]),
            Err(ViewError::Rounds)
        ));
    }
    let last = render(vec![round(u32::MAX)]).unwrap();
    assert_eq!(last.rounds[0].end, 1_u64 << 32);
    assert_eq!(last.round_index(u32::MAX), Some(0));
    let missing = render(vec![]).unwrap();
    assert_eq!(missing.diagnostics["unsegmented"], 1);
    assert_eq!(missing.rounds[0].start, 85);
    assert_eq!(missing.rounds[0].live, None);
}

#[test]
fn stable_event_and_state_order_uses_source_position_only_as_a_tiebreak() {
    let replay = vrf_game::read(&vrf_testkit::replay_preamble())
        .unwrap()
        .summary;
    let mut out = Timeline::default();
    out.emit(3, 0, None, Activity::Switch);
    out.emit(1, 4, None, Activity::Defuse);
    out.emit(1, 3, None, Activity::Planting);
    out.emit(1, 4, None, Activity::Explode);
    out.state(9, 11, 2, Change::Credits(20));
    out.state(9, 8, 2, Change::Credits(50));
    out.state(9, 11, 2, Change::Credits(10));
    out.note("unknownRevive");
    out.note("invalidFuse");
    let bundle = out.bundle(vec![], vec![], &replay, 12);
    assert_eq!(
        bundle
            .events
            .iter()
            .map(|e| e.action.kind())
            .collect::<Vec<_>>(),
        ["planting", "defuse", "explode", "switch"]
    );
    let balances: Vec<_> = bundle
        .states
        .iter()
        .filter_map(|state| {
            if let Change::Credits(n) = state.change {
                Some(n)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(balances, [50, 20, 10]);
    assert_eq!(bundle.layers()["revive"], "partial");
    assert_eq!(bundle.layers()["fuse"], "partial");
    assert_eq!(bundle.layers()["magazineAmmo"], "unavailable");
    assert_eq!(bundle.layers()["blind"], "empty");
}
