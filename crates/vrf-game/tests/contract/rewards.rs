#![forbid(unsafe_code)]

//! Compare the sparse raw history with the match-level reward lifetimes.
use super::support::*;
use vrf_decode::{Observation, Route, Value, replicated::tracked_rewards};
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    MatchSummary, RewardEnd, review,
    ultimates::rewards::{self, Reason, Role},
};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{Members, array, uint},
    schema::{Group, Snapshot},
};

const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const ROOT: u32 = 976_048_801;
fn label(name: &str) -> BitBuf {
    let mut value = vec![false];
    value.fstring(name).i32(0);
    value
}
fn edit(amount: u32) -> Members {
    let mut members = (0..9)
        .map(|i| (19 + i, uint(if i == 5 { amount.into() } else { 0 }, 32)))
        .collect::<Members>();
    members.extend([
        (28, label("Kill")),
        (30, uint(1, 32)),
        (31, uint(0, 2)),
        (32, uint(1, 3)),
    ]);
    members
}

fn build(patches: Vec<BitBuf>, late_owners: bool) -> (MatchSummary, rewards::History) {
    let mut group = Group::new(2, INFO, 33)
        .field(11, "Owner", 1_022_089_157)
        .field(18, "TrackedRewards", ROOT);
    for member in vrf_data::reflection::MEMBERS
        .iter()
        .filter(|v| v.root == ROOT && v.parent == ROOT)
    {
        group = group.field(
            18 + member.relative_handle,
            member.name,
            member.compatible_checksum,
        );
    }
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, PLAYER, 30)
                .field(11, "Owner", 1_022_089_157)
                .field(29, "PlayerInfo", 2_773_443_645),
            group,
        ],
    });
    let mut b = review::Builder::new(review::Selection {
        combat: true,
        rewards: true,
        ..Default::default()
    });
    let routes = b.requirements().routes();
    let mut r = summary(routes);
    b.observe(&ReplayEvent::Metadata(&r.metadata)).unwrap();
    let actors = [open(2, PLAYER), open(4, INFO)];
    let owners = [
        reference(field(2, PLAYER, 11, "Owner", 1_022_089_157), 8),
        reference(field(4, INFO, 11, "Owner", 1_022_089_157), 8),
    ];
    let mut fields = vec![reference(
        field(2, PLAYER, 29, "PlayerInfo", 2_773_443_645),
        4,
    )];
    if !late_owners {
        fields.extend_from_slice(&owners);
    }
    let mut obs = Vec::new();
    for bits in patches {
        let (bytes, n) = bits.finish();
        let value = Value::TrackedRewards(tracked_rewards(&bytes, n, 18).unwrap());
        let mut f = field(4, INFO, 18, "TrackedRewards", ROOT);
        f.bit_count = n;
        f.raw_bits = Some(bytes.into());
        let start = fields.len();
        fields.push(f);
        obs.push(Observation {
            route: Route::TrackedRewards,
            fields: start..start + 1,
            value: Ok(value),
        });
    }
    if late_owners {
        fields.extend(owners);
    }
    b.observe(&ReplayEvent::Records(ReplayRecords {
        schema: registry.packet_schema(),
        actors: &actors,
        fields: &fields,
        wire_routes: routes,
        wire_values: Some(&obs),
        ..Default::default()
    }))
    .unwrap();
    count(&mut r, &fields, &actors, &obs);
    let h = b.finish(&r).unwrap();
    let rewards = h.rewards.unwrap();
    assert!(rewards.refused.is_empty());
    (h.game.unwrap().unwrap(), rewards)
}

#[test]
fn a_repeat_requires_a_unique_old_and_new_slot_and_all_words() {
    let full = edit(1);
    for (capacity, current, expected) in [
        (1, vec![(0, full.clone())], 1),
        (3, vec![(0, full.clone())], 0),
        (2, vec![(0, full.clone()), (1, full.clone())], 0),
        (1, vec![(0, full[1..].to_vec())], 0),
        (1, vec![(0, edit(2))], 0),
    ] {
        let (summary, history) = build(
            vec![array(3, &[(2, full.clone())]), array(capacity, &current)],
            false,
        );
        assert_eq!(history.slot_repeats().count(), expected);
        let ledger = summary.rewards.unwrap();
        assert_eq!(ledger.verified_player_state(4), Some(2));
        assert_eq!(ledger.windows, 2);
        assert_eq!(history.edits[0].binding.shared_owner_state, Some(2));
        if expected == 1 {
            let (edit, witness) = history.slot_repeats().next().unwrap();
            assert_eq!((edit.value.index, witness.slot), (0, 2));
            assert_eq!(history.pulses().count(), 2);
            assert_eq!(history.retirements[0].reason, Reason::Truncated);
            assert_eq!(ledger.unobserved_slots_truncated, 1);
            assert!(matches!(ledger.lives[0].end, RewardEnd::Truncated(_)));
        }
    }
}

#[test]
fn late_owners_corroborate_summary_but_do_not_rewrite_prior_direct_evidence() {
    let (game, h) = build(
        vec![
            array(1, &[(0, edit(3))]),
            array(1, &[(0, vec![(28, label("Death")), (32, uint(2, 3))])]),
            array(1, &[(0, vec![(24, uint(5, 32))])]),
            array(1, &[(0, vec![(24, uint(5, 32))])]),
            array(1, &[(0, vec![(28, label("Kill-extra"))])]),
            array(0, &[]),
            array(1, &[(0, vec![(24, uint(1, 32))])]),
        ],
        true,
    );
    assert!(
        h.edits
            .iter()
            .all(|e| e.binding.player() == Some(2) && e.binding.shared_owner_state.is_none())
    );
    assert_eq!(
        h.pulses().map(|(e, n)| (e.role(), n)).collect::<Vec<_>>(),
        [(Some(Role::Kill), 3), (Some(Role::Death), 2), (None, 1)]
    );
    assert!(!h.edits[1].transmitted(5));
    assert!(!h.edits[1].transmitted(usize::MAX));
    assert_eq!(h.edits[1].value.words[5], Some(3u32.to_le_bytes()));
    assert_eq!(h.life(4, 0, h.edits[1].first_row).count(), 3);
    assert_eq!(h.retirements.len(), 3);
    assert_eq!(
        game.public_text().reward_names.unwrap(),
        [Some("Kill"), Some("Death"), None, None]
    );
    assert_eq!(game.rewards.unwrap().verified_player_state(4), Some(2));
}

#[test]
fn renames_inherit_or_replace_text_without_changing_retired_lives() {
    fn localized(key: &str) -> BitBuf {
        let mut bits = BitBuf::new();
        bits.u32(0)
            .u8(11)
            .bit(false)
            .fstring("Rewards")
            .i32(0)
            .fstring(key);
        bits
    }

    let mut first = edit(3);
    first.insert(10, (29, localized("First")));
    let (game, _) = build(
        vec![
            array(1, &[(0, first)]),
            array(1, &[(0, vec![(28, label("Death"))])]),
            array(
                1,
                &[(0, vec![(28, label("Kill")), (29, localized("Next"))])],
            ),
        ],
        false,
    );
    let lives = game.rewards.unwrap().lives;
    assert_eq!(lives.len(), 3);
    for (life, (name, key)) in
        lives
            .iter()
            .zip([("Kill", "First"), ("Death", "First"), ("Kill", "Next")])
    {
        assert_eq!(life.values.name.as_deref(), Some(name));
        assert_eq!(life.values.instances, Some(1));
        assert_eq!(life.values.words[5], Some(3u32.to_le_bytes()));
        let Some(vrf_decode::FTextTree::StringTable { key: text, .. }) =
            &life.values.localized_name
        else {
            panic!("missing reward text");
        };
        assert_eq!(text, key);
    }
}

#[test]
fn interleaved_actors_fold_each_window_in_its_own_clock_order() {
    use vrf_decode::Routes;
    use vrf_game::MatchBuilder;

    let mut replay = summary(Routes::GAMEPLAY);
    let mut builder = MatchBuilder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let mut rows = Vec::new();
    let mut values = Vec::new();
    for (actor, time, bits) in [
        (6, 30, array(1, &[(0, vec![(28, label("Death"))])])),
        (4, 20, array(1, &[(0, edit(3))])),
        (6, 10, array(1, &[(0, edit(7))])),
        (6, 50, array(0, &[])),
    ] {
        let (raw, length) = bits.finish();
        let delta = tracked_rewards(&raw, length, 18).unwrap();
        let mut row = at(field(actor, INFO, 18, "TrackedRewards", ROOT), time);
        row.bit_count = length;
        row.raw_bits = Some(raw.into());
        let start = rows.len();
        rows.push(row);
        values.push(Observation {
            route: Route::TrackedRewards,
            fields: start..start + 1,
            value: Ok(Value::TrackedRewards(delta)),
        });
    }
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            fields: &rows,
            wire_routes: Routes::GAMEPLAY,
            wire_values: Some(&values),
            ..Default::default()
        }))
        .unwrap();
    count(&mut replay, &rows, &[], &values);
    let ledger = builder.finish(&replay).unwrap().rewards.unwrap();
    assert_eq!(ledger.windows, 4);
    let order: Vec<_> = ledger
        .lives
        .iter()
        .map(|life| {
            (
                life.info_net_guid,
                life.first.parent_row_ordinal,
                life.values.name.as_deref().unwrap(),
                u32::from_le_bytes(life.values.words[5].unwrap()),
            )
        })
        .collect();
    assert_eq!(
        order,
        [(6, 2, "Kill", 7), (6, 0, "Death", 7), (4, 1, "Kill", 3)]
    );
    assert!(matches!(ledger.lives[1].end, RewardEnd::Truncated(at) if at.time_ms == 50));
}
