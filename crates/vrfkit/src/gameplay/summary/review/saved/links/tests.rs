//! Complete-population joins must stay independent of prior-only bindings.
use super::*;
use crate::{
    gameplay::{
        health::Evidence,
        review::saved::{Checkpoint, Reports, Selection},
        tests::{declaration, open, subject},
        ultimates::Position,
    },
    groups::BOMB_PLAYER_STATE,
};

fn at(actor: u32, row: u64) -> Position {
    Position::new(&declaration(1, actor, 0), row)
}

fn sample() -> (Context, Subject) {
    let mut c = Context::default();
    for actor in [8, 12, 14, 16] {
        let path = if actor == 8 {
            "reporter"
        } else {
            BOMB_PLAYER_STATE
        };
        c.stream.actors.observe(&open(actor, path), |_| true);
    }
    for (actor, row) in [(8, 21), (12, 22)] {
        c.bindings.push(Evidence {
            row_ordinal: row,
            source: at(actor, row).source,
            kind: EvidenceKind::Owner,
            value: Some(EvidenceValue::Reference(10)),
        });
    }
    let field = subject(14, "a");
    let id = Subject::from_fstring(field.raw_bits.as_deref().unwrap(), field.bit_count).unwrap();
    c.accounts.push((at(14, 23), Some(id.clone())));
    (c, id)
}

#[test]
fn same_time_joins_keep_both_sides_and_reject_a_second_reverse_claim() {
    let (mut c, id) = sample();
    let links = Links::new(&c);
    assert_eq!(
        links.identity(999, &id),
        Some(Identity {
            player: 14,
            identity_row: 23
        })
    );
    assert_eq!(
        links.owner(999, 8),
        Some(Ownership {
            player: 12,
            controller: 10,
            owner_row: 21,
            state_owner_row: 22
        })
    );
    assert_eq!(links.identity(998, &id), None);
    assert_eq!(links.owner(998, 8), None);
    assert_eq!(links.owner(999, 12), None);
    c.accounts.push((at(16, 24), Some(id.clone())));
    c.bindings.push(Evidence {
        row_ordinal: 25,
        source: at(16, 25).source,
        ..c.bindings[1]
    });
    let ambiguous = Links::new(&c);
    assert_eq!(ambiguous.identity(999, &id), None);
    assert_eq!(ambiguous.owner(999, 8), None);
}

#[test]
fn invalid_and_duplicate_forward_keys_do_not_leave_the_first_write_live() {
    for duplicate in [false, true] {
        let (mut c, id) = sample();
        c.accounts.push((at(14, 24), duplicate.then(|| id.clone())));
        c.bindings.push(Evidence {
            row_ordinal: 25,
            value: duplicate.then_some(EvidenceValue::Reference(10)),
            ..c.bindings[0]
        });
        let links = Links::new(&c);
        assert_eq!(links.identity(999, &id), None);
        assert_eq!(links.owner(999, 8), None);
    }
}

fn example() -> (combat::Report, History) {
    let mut position = at(8, 20);
    position.source.object_net_guid = Some(18);
    let (c, id) = sample();
    let links = Links::new(&c);
    let main = combat::Report {
        fields: 10..21,
        position,
        reporter: Some(12),
        interactions: vec![combat::Interaction {
            round_index: 2,
            report_index: 1,
            interaction_index: 4,
            round_number: Some(3),
            participant_row: Some(11),
            participant: Some(14),
            dealt: None,
            received: None,
            assist_type: Some((12, 3)),
            killer: Some((13, 16)),
            regions: Vec::new(),
        }],
    };
    let window = Report {
        fields: 10..21,
        position,
        reporter: None,
        same_time_reporter: links.owner(999, 8),
        pairs: vec![Pair {
            round_index: 2,
            report_index: 1,
            interaction_index: 4,
            round_number: Some(3),
            participant_row: Some(11),
            participant: None,
            same_time_participant: links.identity(999, &id),
            dealt_regions: 1,
            received_regions: 0,
            assist_type: Some((12, 0)),
            killer: Some((13, 0)),
        }],
    };
    let history = History {
        selected: Selection {
            reports: true,
            ..Selection::default()
        },
        checkpoints: vec![Checkpoint {
            index: 0,
            fields: 0..24,
            actors: 0..4,
            reports: Some(Reports {
                windows: vec![window],
                refused: Vec::new(),
            }),
            spike: None,
            rewards: None,
            streaks: None,
            items: None,
            phases: None,
            blinds: None,
        }],
    };
    (main, history)
}

#[test]
fn a_later_pair_may_be_cleared_and_never_changes_the_original() {
    let (main, h) = example();
    let found = h.pairs_for(&main, 0).collect::<Vec<_>>();
    assert_eq!(found.len(), 1);
    let (index, report, pair) = found[0];
    assert_eq!(index, 0);
    assert_eq!((report.reporter, pair.participant), (None, None));
    assert_eq!(
        (pair.assist_type, pair.killer),
        (Some((12, 0)), Some((13, 0)))
    );
    assert_eq!(main.interactions[0].assist(), Some((3, 16)));
    assert_eq!(h.pairs_for(&main, 1).count(), 0);
}

#[test]
fn require_one_component_and_slot_before_comparing_both_roles_and_round() {
    for case in 0..12 {
        let (mut main, mut h) = example();
        let windows = &mut h.checkpoints[0].reports.as_mut().unwrap().windows;
        let w = &mut windows[0];
        match case {
            0 => w.reporter = Some(16),
            1 => w.pairs[0].participant = Some(16),
            2 => w.same_time_reporter = None,
            3 => w.pairs[0].same_time_participant = None,
            4 => w.pairs[0].round_number = Some(4),
            5 => w.pairs[0].report_index = 0,
            6 => main.position.source.object_net_guid = Some(20),
            7 => main.interactions[0].participant = None,
            8 => main.reporter = None,
            9 => w.pairs.push(Pair {
                participant: Some(16),
                ..w.pairs[0]
            }),
            10 => windows.push(Report {
                reporter: Some(16),
                ..windows[0].clone()
            }),
            _ => w.pairs[0].same_time_participant.as_mut().unwrap().player = 16,
        }
        assert_eq!(h.pairs_for(&main, 0).count(), 0, "case {case}");
    }
}
