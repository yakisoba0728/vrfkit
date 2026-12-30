#![forbid(unsafe_code)]

//! Redundant native uses, signed deltas, and the two independent baselines.
use super::{STATE, support::*};
use vrf_engine::{ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::{
    classes::Agent,
    review::{Builder, Selection},
    ultimates::{
        Change, Error, Origin,
        evidence::{self, Check, Debit, Mode, Signal},
    },
};
use vrf_records::{FieldRecord, FieldValue};
use vrf_testkit::{
    Build, Replay,
    event::EventKind,
    schema::{Group, Snapshot},
};

const AWAY: &str = "/Game/GameModes/Components/Comp_AFKDetection_RoundPercentage.Comp_AFKDetection_RoundPercentage_C";
fn column(time: u32, handle: u32, value: i32) -> FieldRecord {
    let (name, crc) = match handle {
        200 => ("bUltimateActive", 451_234_599),
        201 => ("NumUltimatePoints", 3_828_482_062),
        202 => ("TotalAcquiredUltimatePoints", 256_783_480),
        _ => unreachable!(),
    };
    let mut row = field(2, PLAYER, handle, name, crc);
    row.time_ms = time;
    if handle == 200 {
        row.bit_count = 1;
        row.raw_bits = Some(vec![value as u8].into());
        row
    } else {
        int(row, value)
    }
}
fn pair(time: u32, held: i32, acquired: i32) -> [FieldRecord; 2] {
    [column(time, 201, held), column(time, 202, acquired)]
}
fn read(fields: &[FieldRecord], uses: &[u32]) -> evidence::History {
    read_with_start(fields, uses, None)
}
fn read_with_start(fields: &[FieldRecord], uses: &[u32], start: Option<u32>) -> evidence::History {
    let class = Agent::Phoenix.character_class();
    let schema = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, PLAYER, 204)
                .field(198, "SpawnedCharacter", 1_413_303_948)
                .field(200, "bUltimateActive", 451_234_599)
                .field(201, "NumUltimatePoints", 3_828_482_062)
                .field(202, "TotalAcquiredUltimatePoints", 256_783_480),
            Group::new(2, class, 16).field(14, "PlayerState", 3_964_024_390),
            Group::new(3, AWAY, 3).field(2, "bIsPenalizedForBeingAway", 3_910_849_007),
        ],
    });
    let selection = Selection {
        ultimates: true,
        ..Default::default()
    };
    assert!(
        selection.resolved().rewards && selection.resolved().orbs && selection.requires_match()
    );
    let actors = [open(2, PLAYER), open(4, class), open(6, STATE)];
    let mut builder = Builder::new(selection);
    let opts = builder.requirements();
    let mut native = Replay::new(Build::V1311);
    if let Some(t) = start {
        native.event(&EventKind::RoundStarted(1).at(t));
    }
    for &t in uses {
        native.event(&EventKind::CharacterUltimateUsed(4).at(t));
    }
    let mut replay = ReplayReader::new(opts)
        .read(&native.finish(), &mut builder)
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            actors: &actors,
            fields,
            schema: schema.packet_schema(),
            wire_routes: opts.routes(),
            wire_values: Some(&[]),
            ..Default::default()
        }))
        .unwrap();
    count(&mut replay, fields, &actors, &[]);
    let history = builder.finish(&replay).unwrap();
    assert!(history.orbs.is_some() && history.rewards.is_some() && history.combat.is_none());
    history.ultimates.unwrap()
}

#[test]
fn reset_adjacency_uses_phase_time_and_ordinal_even_after_a_clock_regression() {
    for (unknown, expected) in [(800, true), (650, false), (700, false)] {
        let mut rows = pair(500, 7, 7).to_vec();
        rows.extend([column(510, 200, 1), column(600, 200, 0)]);
        for (code, ms) in [(2, 600), (201, unknown), (3, 700)] {
            for mut row in phase(code, ms) {
                row.actor_net_guid = 6;
                row.channel_index = 6;
                row.packet_id = 0;
                rows.push(row);
            }
        }
        rows.push(column(700, 201, 0));
        let history = read_with_start(&rows, &[], Some(700));
        let debit = history.steps.last().unwrap();
        assert_eq!(debit.debit_pattern, Some(Debit::Other));
        assert_eq!(debit.reset_span, expected.then_some(0));
        assert_eq!(
            debit.debit_with_reset(),
            Some(if expected {
                Debit::ResetThenBuy
            } else {
                Debit::Other
            })
        );
    }
}

#[test]
fn first_write_and_assumed_zero_advance_independently() {
    let [a, b] = pair(500, 3, 3);
    let h = read(&[a, b, column(540, 202, 4), column(560, 201, 0)], &[]);
    assert_eq!(h.mode, Some(Mode::Bomb));
    assert_eq!(h.steps[0].status, Check::Baseline);
    assert_eq!(h.steps[0].measured(), None);
    assert_eq!(
        h.steps[0].conditional,
        Some(Change {
            grant: 3,
            removed: 0
        })
    );
    assert_eq!(
        h.steps[1].measured(),
        Some(Change {
            grant: 1,
            removed: 1
        })
    );
    assert_eq!(
        h.steps[2].measured(),
        Some(Change {
            grant: 0,
            removed: 3
        })
    );
    let measured = h.totals(Origin::FirstWrite).unwrap();
    let assumed = h.totals(Origin::Zero).unwrap();
    assert_eq!(
        (
            measured.baselines,
            measured.changes,
            measured.net(),
            measured.flat_mixed
        ),
        (1, 2, -3, 1)
    );
    assert_eq!(
        (assumed.baselines, assumed.changes, assumed.net()),
        (0, 3, 0)
    );
    let [a, b] = pair(500, 1, 3);
    let [c, d] = pair(540, 2, 4);
    let h = read(&[a, b, c, d], &[]);
    assert_eq!(h.steps[0].conditional_status, Check::InitialMismatch);
    assert_eq!(h.steps[1].conditional_status, Check::Baseline);
    assert_eq!(h.steps[1].status, Check::Compared);
}

#[test]
fn missing_or_inconsistent_observations_require_another_pair() {
    let mut rows = vec![column(500, 201, 1), column(510, 202, 2)];
    rows.extend(pair(520, 3, 3));
    rows.extend(pair(530, 4, 3));
    rows.extend(pair(540, 2, 5));
    rows.extend(pair(550, 4, 6));
    rows.extend(pair(560, -1, 7));
    let h = read(&rows, &[]);
    assert_eq!(
        h.steps.iter().map(|s| s.status).collect::<Vec<_>>(),
        [
            Check::MissingPair,
            Check::MissingPair,
            Check::Baseline,
            Check::OutOfRange,
            Check::Baseline,
            Check::NegativeResidual,
            Check::OutOfRange
        ]
    );
    assert_eq!(h.steps.last().unwrap().step.balance.held, Some(-1));
}
#[test]
fn a_split_pair_does_not_discard_independent_signals() {
    let [a, b] = pair(500, 1, 1);
    let mut away = field(2, AWAY, 2, "bIsPenalizedForBeingAway", 3_910_849_007);
    away.object_net_guid = Some(10);
    away.raw_bits = Some(vec![1].into());
    away.bit_count = 1;
    let mut bad = away.clone();
    bad.value = FieldValue::Bool(false);
    let h = read(&[a, away, b, bad], &[]);
    assert_eq!(h.balances.unwrap_err(), Error::Order { row: 2 });
    assert!(h.steps.is_empty());
    assert_eq!(h.markers.len(), 1);
    assert_eq!(h.markers[0].signal, Signal::Penalty(true));
    assert_eq!(h.refused, [3]);
}

#[test]
fn duplicate_uses_group_only_after_a_stable_reciprocal_link() {
    let body = Agent::Phoenix.character_class();
    let mut rows = vec![
        spawned(2, 4),
        reference(field(4, body, 14, "PlayerState", 3_964_024_390), 2),
    ];
    rows.extend(pair(600, 7, 7));
    rows.extend([
        column(710, 200, 1),
        column(720, 200, 1),
        column(730, 201, 0),
        column(1000, 200, 0),
    ]);
    let uses = [500, 700, 700];
    let h = read(&rows, &uses);
    let events = &h.balances.as_ref().unwrap().uses;
    assert!(events[0].link.is_none());
    assert!(events[1].link.is_some() && events[2].link.is_some());
    assert_eq!(h.use_groups.len(), 1);
    assert_eq!(h.use_groups[0].events, [1, 2]);
    assert_eq!(h.spans.len(), 1);
    assert_eq!(h.spans[0].uses, [0]);
    assert!(h.spans[0].contains(710) && !h.spans[0].contains(1000));
    assert_eq!(h.steps[1].debit_pattern, Some(Debit::NearUse));
    assert_eq!(h.steps[0].cost, Some(7));
    let mut changed = spawned(2, 8);
    changed.time_ms = 700;
    rows.insert(4, changed);
    let h = read(&rows, &uses);
    assert!(h.use_groups.is_empty());
    assert!(h.balances.unwrap().uses.iter().all(|u| u.link.is_none()));
}
