#![forbid(unsafe_code)]

use super::*;
use vrf_records::ActorRecord;

fn run(inputs: &[(u32, Reading)], conflict: bool) -> Timeline {
    let mut classes = Classes::default();
    classes.observe(&[ActorRecord {
        event: "open",
        actor_net_guid: 14,
        class_path: Some(PLASMA.into()),
        ..ActorRecord::default()
    }]);
    let mut history = Vitals::default();
    history.bind(14, 16);
    if conflict {
        history.bind(14, 18);
    }
    for (order, &(t, reading)) in inputs.iter().enumerate() {
        history.log.push((
            At {
                t,
                order: order as u64,
                packet: Some(6),
                item: 14,
            },
            reading,
        ));
    }
    let mut output = Timeline::default();
    history.finish(&Players::fixture(), &classes, &mut output);
    output
}

#[test]
fn attach_can_use_same_tick_item_life_and_remember_earlier_pool() {
    use Reading::*;
    let result = run(
        &[
            (19, Pool(10.0)),
            (20, Life(None, Some(25.0))),
            (20, Owner(Some(2))),
            (22, Owner(Some(2))),
            (25, Life(Some(2), Some(0.0))),
            (25, Life(None, None)),
            (26, Owner(None)),
        ],
        false,
    );
    let changes: Vec<_> = result.states.iter().map(|s| s.change).collect();
    assert!(matches!(
        &changes[..],
        [
            Change::ArmorType(Some("Plasma")),
            Change::Armor(Some(25.0)),
            Change::RegenPool(10.0),
            Change::Armor(Some(0.0)),
            Change::ArmorType(None),
            Change::Armor(None),
        ]
    ));
    assert!(result.states.iter().all(|s| s.p == 1));
    assert!(result.diagnostics.is_empty());
    let late = run(&[(20, Life(None, Some(25.0))), (21, Owner(Some(2)))], false);
    assert!(matches!(late.states[1].change, Change::Armor(None)));
    assert_eq!(late.diagnostics["unplacedArmorLife"], 1);
}

#[test]
fn a_section_collision_cannot_publish_health_for_the_wrong_attachment() {
    use Reading::*;
    let inputs = [(1, Owner(Some(2))), (2, Life(Some(2), Some(5.0)))];
    let result = run(&inputs, true);
    assert!(result.states.is_empty());
    assert_eq!(result.diagnostics["invalidShield"], 2);

    let transfer = run(
        &[
            (
                1,
                Slot {
                    body: 2,
                    empty: false,
                },
            ),
            (
                2,
                Slot {
                    body: 6,
                    empty: false,
                },
            ),
            (3, Life(Some(2), Some(3.0))),
            (4, Life(Some(6), Some(2.0))),
        ],
        false,
    );
    assert_eq!(transfer.diagnostics["unplacedArmorLife"], 1);
    let published: Vec<_> = transfer
        .states
        .iter()
        .filter_map(|row| {
            if let Change::Armor(Some(n)) = row.change {
                Some((row.p, n))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(published, [(2, 2.0)]);
    assert!(
        transfer.states.iter().any(|row| {
            row.p == 1 && row.t == 2 && matches!(row.change, Change::ArmorType(None))
        })
    );
}
