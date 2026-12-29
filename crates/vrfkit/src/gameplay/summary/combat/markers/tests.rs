use super::*;
use crate::gameplay::{combat::Agreement, scores::example_hit};

fn raw() -> health::Assist {
    health::Assist {
        values: health::AssistValues {
            player_state_net_guid: 2,
            assist_type: 3,
            equippable: None,
            tag_index: Some(65535),
        },
        equippable_class: None,
        equippable_package: None,
        tag_name: None,
    }
}

fn entry() -> Assist {
    Assist {
        player_state: 2,
        rpc_type: 3,
        opposed_credit: Some(true),
        report: Agreement::Missing,
        delayed: None,
    }
}

#[test]
fn assist_detail_needs_the_same_list_entry_actor_respawn_and_recipient() {
    let mut hit = example_hit(10, 80., 1, 80);
    hit.damage.assists = Some(vec![raw()]);
    let assist = entry();
    let first = example_hit(10, 20., 0, 5);
    let mut earlier = vec![first; 7];
    earlier[1].victim_player_state = 12;
    earlier[2].position.source.actor_net_guid = 202;
    earlier[3].damage.victim_respawn_number += 1;
    earlier[4].damage.damager_player_state = 4;
    earlier[5].fields.end = 90;
    earlier[6].position.source.packet_id += 1;
    let evidence = AssistEvidence::from_hits(&assist, &hit, 0, &earlier).unwrap();
    assert_eq!(evidence.prior_hits, [&earlier[0]]);
    assert!(evidence.has_positive_damage());
    assert_eq!(evidence.source.values.tag_index, Some(65535));
    assert!(AssistEvidence::from_hits(&assist, &hit, 1, &earlier).is_none());
    for different in [
        Assist {
            player_state: 4,
            ..entry()
        },
        Assist {
            rpc_type: 4,
            ..entry()
        },
    ] {
        assert!(AssistEvidence::from_hits(&different, &hit, 0, &earlier).is_none());
    }
}

#[test]
fn separate_positive_amounts_cannot_substitute_for_one_positive_call() {
    let mut hit = example_hit(10, 80., 1, 80);
    hit.damage.assists = Some(vec![raw()]);
    let mut first = example_hit(10, 20., 0, 5);
    first.damage.damage_dealt = 0.;
    let second = example_hit(10, 0., 0, 40);
    let assist = entry();
    let earlier = [first, second];
    let evidence = AssistEvidence::from_hits(&assist, &hit, 0, &earlier).unwrap();
    assert_eq!(evidence.prior_hits.len(), 2);
    assert!(!evidence.has_positive_damage());
}

#[test]
fn marker_names_do_not_bypass_an_unrelated_package_or_outer() {
    let label = "Default__Buff_Assist_Heal_C";
    let record = |net_guid, path: &str, outer_net_guid| NetGuidRecord {
        net_guid,
        path: path.into(),
        outer_net_guid,
    };
    let mut registry = [
        record(5, label, Some(7)),
        record(7, "/Game/Buffs/AssistBuffs/Buff_Assist_Heal", None),
    ];
    assert_eq!(
        MarkerKind::read(&registry, 5, label),
        Some(MarkerKind::Heal)
    );
    assert_eq!(MarkerKind::read(&registry, 1, label), None);
    assert_eq!(
        MarkerKind::read(&registry, 5, "Default__Buff_Assist_Resurrection_C"),
        None
    );
    registry[1].outer_net_guid = Some(11);
    assert_eq!(MarkerKind::read(&registry, 5, label), None);
    registry[1] = record(7, "/Game/Buffs/AssistBuffs/Buff_Assist_Resurrection", None);
    assert_eq!(MarkerKind::read(&registry, 5, label), None);
    let res = "Default__Buff_Assist_Resurrection_C";
    registry[0] = record(5, res, Some(7));
    assert_eq!(
        MarkerKind::read(&registry, 5, res),
        Some(MarkerKind::Resurrection)
    );
    registry[0] = record(4, res, Some(7));
    assert_eq!(MarkerKind::read(&registry, 4, res), None);
}

#[test]
fn a_static_class_and_an_instance_have_different_equipment_checks() {
    let actor = Associated {
        actor: 8,
        opening: 4,
        path: "/Game/Example.Example_C".into(),
    };
    let mut a = raw();
    assert_eq!(actor.agrees(&a), None);
    a.values.equippable = Some(Equippable::Instance(0));
    assert_eq!(actor.agrees(&a), None);
    a.values.equippable = Some(Equippable::Instance(10));
    assert_eq!(actor.agrees(&a), Some(false));
    a.values.equippable = Some(Equippable::Instance(8));
    assert_eq!(actor.agrees(&a), Some(true));
    a.values.equippable = Some(Equippable::Class(9));
    a.equippable_class = Some("Example_C".into());
    assert_eq!(actor.agrees(&a), None);
    a.equippable_package = Some("/Game/Other".into());
    assert_eq!(actor.agrees(&a), Some(false));
    a.equippable_package = Some("/Game/Example".into());
    assert_eq!(actor.agrees(&a), Some(true));
}
