#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_decode::{
    connection_status as status,
    fastarray::{ChecksumMode, decode_fast_array_delta},
    replicated::{delta::*, value::Kind, *},
    structs::*,
    unique_net_id,
};
use vrf_testkit::{BitBuf, BitWrite, replication::*};

fn fname(s: &str) -> BitBuf {
    let mut b = vec![false];
    b.fstring(s).i32(0);
    b
}

#[test]
fn declared_rows_keep_wire_order_and_require_identical_aliases() {
    let data = array(
        4,
        &[
            (3, vec![(1, uint(5, 32)), (2, uint(5, 32))]),
            (0, vec![(1, uint(8, 32))]),
        ],
    );
    let labels = [None, Some("RoundNumber"), Some("RoundNumber")];
    let mut bytes = data.finish().0;
    let rows = decode_round_infos(&mut Cursor::new(&bytes[..]), &labels).unwrap();
    assert_eq!(
        rows.iter()
            .map(|v| (v.index, v.round_number))
            .collect::<Vec<_>>(),
        [(3, Some(5)), (0, Some(8))]
    );
    bytes[10] ^= 1;
    assert!(matches!(
        decode_round_infos(&mut Cursor::new(&bytes[..]), &labels),
        Err(StructBlobError::DuplicateMember { handle: 2, .. })
    ));
    let bytes = array(1, &[(0, vec![(0, guid(134)), (1, uint(9800, 32))])])
        .finish()
        .0;
    let row = decode_team_economy_declared(
        &mut Cursor::new(&bytes[..]),
        &[Some("241"), Some("LoadoutValue")],
    )
    .unwrap()
    .remove(0);
    assert_eq!(
        (row.team_component_net_guid(), row.loadout_value),
        (Some(134), Some(9800))
    );
}

#[test]
fn round_results_have_strict_and_declared_views() {
    let layout = RoundResultLayout::for_branch("++Ares-Core+release-13.11").unwrap();
    assert!(layout.expanded());
    let p = layout.parent();
    let mut labels = vec![None; p as usize + 13];
    for (i, name) in [
        (1, "WinningTeamMode"),
        (2, "WinningTeam"),
        (3, "WinningTeamRole"),
        (4, "TeamResults"),
        (5, "TeamName"),
        (6, "TeamNumber"),
        (7, "TeamRole"),
        (8, "TeamOutcome"),
        (10, "RoundResult"),
        (11, "EliminatedTeams"),
    ] {
        labels[p as usize + i] = Some(name);
    }
    let team = |s: &str, n| {
        vec![
            (p + 5, fname(s)),
            (p + 6, uint(n, 32)),
            (p + 7, uint(n, 3)),
            (p + 8, uint(n, 3)),
        ]
    };
    let fields = vec![
        (p + 1, uint(2, 3)),
        (p + 2, fname("Red")),
        (p + 3, uint(1, 3)),
        (p + 4, dense(&[team("Red", 1), team("Blue", 2)])),
        (p + 10, uint(2, 4)),
        (p + 11, dense(&[vec![(p + 12, guid(42))]])),
    ];
    let (bytes, bits) = array(12, &[(6, fields)]).finish();
    let change = layout.decode(&bytes, bits).unwrap().remove(0);
    let row = decode_round_results(
        &mut Cursor::with_bit_len(&bytes, bits.into()).unwrap(),
        &labels,
    )
    .unwrap()
    .remove(0);
    assert_eq!(change.result, row);
    assert_eq!(row.round_number, 6);
    assert_eq!(row.round_result, Some(AresRoundOutcome::Detonate));
    assert_eq!(row.winning_team_role, Some(AresTeamRole::Attacker));
    assert_eq!(change.leaf_count(), 13);
    assert_eq!(change.eliminated_teams.unwrap()[0].component_net_guid, 42);
    for cut in 0..bits {
        assert!(
            layout
                .decode(&bytes[..cut.div_ceil(8) as usize], cut)
                .is_err()
        );
    }
}

#[test]
fn exact_rewards_preserve_resize_and_word_positions() {
    assert!(tracked_rewards(&[2, 0, 0], 24, 18).unwrap().trailing_zero);
    assert!(tracked_rewards(&[2, 0], 16, 18).is_err());
    assert!(tracked_rewards(&[4, 0, 0], 24, 21).is_err());
    let (raw, n) = array(
        3,
        &[(
            2,
            vec![
                (22, uint(12, 32)),
                (30, uint(u32::MAX.into(), 32)),
                (31, fname("Bonus")),
                (34, uint(1, 2)),
                (35, uint(2, 3)),
            ],
        )],
    )
    .finish();
    let entry = tracked_rewards(&raw, n, 21).unwrap().writes.remove(0);
    assert_eq!(entry.leaf_count(), 5);
    assert_eq!(entry.index, 2);
    assert_eq!(
        entry.word_writes().collect::<Vec<_>>(),
        [(0, 12), (8, u32::MAX)]
    );
    assert!(tracked_rewards(&raw, n, 18).is_err());
    let bad = dense(&[vec![(31, uint(2, 2))]]).finish();
    assert_eq!(tracked_rewards(&bad.0, bad.1, 18), Err(Error::Value));
}

#[test]
fn actors_resize_and_reveal_tail_updates() {
    let mut slots = vec![Some(256), None, Some(504)];
    let resize = ReferenceList::actors(&[4, 0, 0], 24, 0).unwrap();
    assert!(resize.extra_zero());
    resize.apply(&mut slots);
    assert_eq!(slots, [Some(256), None]);
    let (raw, n) = array(
        2,
        &[(
            1,
            vec![
                (3, guid(132)),
                (4, float(0.)),
                (5, vec![true]),
                (6, guid(14)),
            ],
        )],
    )
    .finish();
    let edit = RevealDelta::decode(&raw, n, RevealLayout::ActorsWithTeam).unwrap();
    assert_eq!(edit.writes()[0].leaf_count(), 4);
    edit.apply(&mut slots);
    assert_eq!(slots, [Some(256), Some(132)]);
    assert!(RevealDelta::decode(&raw, n, RevealLayout::Actors).is_err());
    let (raw, n) = array(2, &[(0, vec![(3, guid(132))])]).finish();
    assert!(RevealDelta::decode(&raw, n, RevealLayout::Characters).is_err());
}

#[test]
fn equipped_items_and_modifiers_are_layout_specific() {
    let fields: Members = (3..=8)
        .map(|h| (h, guid(h * 2 + 1)))
        .chain((9..=12).map(|h| (h, uint(u64::from(h), 32))))
        .chain([
            (13, vec![]),
            (14, dense(&[vec![(15, guid(77)), (16, guid(331))]])),
        ])
        .collect();
    let (raw, n) = dense(&[fields]).finish();
    let item = selected(&raw, n, SelectionLayout::WithMappings)
        .unwrap()
        .remove(0);
    assert_eq!(item.leaf_count(), 13);
    assert_eq!(
        item.references().collect::<Vec<_>>(),
        [7, 9, 11, 13, 15, 17, 77, 331]
    );
    assert!(selected(&raw, n, SelectionLayout::Standard).is_err());
    let (raw, n) = dense(&[vec![(26, guid(132))], vec![(26, guid(260))]]).finish();
    assert_eq!(
        slot_modifiers(&raw, n, ModifierLayout::Components).unwrap(),
        SlotModifiers::Components([132, 260])
    );
    assert!(slot_modifiers(&raw, n, ModifierLayout::Inline).is_err());
}

#[test]
fn nested_subwindows_have_root_relative_offsets_and_opaque_points() {
    let root = Field {
        handle: 2,
        compatible_checksum: 12,
    };
    let resolve = |parent: Field, h| match (parent.handle, h) {
        (2, 3) => Some((99, Layout::Array(Resize::RequireEdits))),
        (3, 4) => Some((77, Layout::Scalar(Kind::Code(3)))),
        (3, 5) => Some((70, Layout::FalliblePoint)),
        _ => None,
    };
    let nested = dense(&[vec![(4, uint(6, 3)), (5, vec![true; 192])]]);
    let array = dense(&[vec![(3, nested)]]);
    let mut packet = uint(21, 5);
    packet.extend_bits(&array);
    let (raw, n) = packet.finish();
    let mut r = Cursor::with_bit_len(&raw, n.into()).unwrap();
    r.take(5).unwrap();
    let delta = delta::read(r, root, Resize::RequireEdits, resolve).unwrap();
    assert_eq!(delta.leaf_counts(), (1, 1));
    let Value::Array(child) = &delta.edits[0].members[0].value else {
        panic!()
    };
    let m = &child.edits[0].members[0];
    assert_eq!(array[m.bit_offset as usize..][..3], uint(6, 3));
    assert_eq!(m.value, Value::Scalar(value::Value::Code(6)));
    assert!(
        delta::decode(&[4, 0, 0], 24, root, Resize::AllowDoubleZero, resolve)
            .unwrap()
            .resize_only()
    );
    assert!(delta::decode(&[4, 0, 0], 24, root, Resize::RequireEdits, resolve).is_err());
    assert!(delta::decode(&[4, 0], 16, root, Resize::AllowDoubleZero, resolve).is_err());
}

fn synthetic_subject() -> BitBuf {
    let mut b = vec![];
    b.u8(248).fstring("Riot").i32(37);
    for i in 0..36 {
        b.u8(if matches!(i, 8 | 13 | 18 | 23) {
            b'-'
        } else {
            b'f'
        });
    }
    b.u8(0);
    b
}

#[test]
fn subject_validation_never_formats_identity_and_requires_observer_match() {
    let id = synthetic_subject();
    let (raw, n) = id.finish();
    let observer = unique_net_id::decode(&raw, n).unwrap();
    assert_eq!(format!("{observer:?}"), "RiotUniqueNetId(<redacted>)");
    assert_eq!(
        value::decode(&raw, n, Kind::UniqueSubject).unwrap(),
        value::Value::Redacted
    );
    let (payload, bits) = array(
        11,
        &[(10, vec![(30, id), (31, vec![false]), (32, uint(4, 3))])],
    )
    .finish();
    assert!(status::decode(&payload, bits, 29).is_err());
    let delta =
        status::decode_with_observer(&payload, bits, 29, "++Ares-Core+release-13.04", observer)
            .unwrap();
    assert_eq!(
        delta.changes[0].subject.as_ref().unwrap().as_str(),
        observer.subject()
    );
    assert!(!format!("{delta:?}").contains(observer.subject()));
    assert!(
        status::decode_with_observer(&payload, bits, 29, "++Ares-Core+release-13.05", observer)
            .is_err()
    );
}

#[test]
fn fast_array_windows_and_ground_declarations() {
    let mut body = vec![true];
    body.i32(2).i32(-1).i32(1).i32(1).i32(37).i32(42);
    let segment = dense(&[vec![(4, uint(7, 8)), (5, uint(9, 8))]]);
    members(
        &mut body,
        &[(0, uint(19, 32)), (2, vec![true]), (3, segment)],
    );
    let (raw, n) = body.finish();
    let delta = decode_fast_array_delta(&raw, n, ChecksumMode::Absent).unwrap();
    let first = &delta.changed_items[0].fields[0];
    assert_eq!(first.payload_bit_offset, 209);
    assert_eq!(delta.deleted_replication_ids, [37]);
    let mut input = vec![false];
    input.sized(&body);
    let (raw, n) = input.finish();
    let resolve = |h| match h {
        0 => Some(fragments::Member::Id),
        2 => Some(fragments::Member::Active),
        3 => Some(fragments::Member::Segments),
        4 => Some(fragments::Member::Begin),
        5 => Some(fragments::Member::End),
        _ => None,
    };
    let entry = fragments::decode(&raw, n, resolve).unwrap().remove(0);
    assert_eq!(entry.changes[0].segments.as_deref(), Some(&[[7, 9]][..]));
    assert!(fragments::decode(&raw, n, |h| resolve(h).filter(|_| h != 5)).is_err());
}
