use super::*;
use crate::gameplay::{health, tests::batch};
use std::collections::{BTreeSet, HashSet};

#[test]
fn catalog_has_unique_paths_and_preserves_codename_case() {
    assert_eq!(CLASSES.len(), 394);
    assert!(CLASSES.windows(2).all(|p| p[0].path < p[1].path));
    let mut agents = BTreeSet::new();
    let mut categories = HashSet::new();
    let mut abilities = 0;
    for class in CLASSES {
        assert_eq!(lookup(class.path), Some(class));
        assert!(lookup(class.path.rsplit_once('.').unwrap().1).is_none());
        assert!(lookup(&class.path.to_ascii_lowercase()).is_none());
        categories.insert(class.category);
        if let Some(ability) = class.ability {
            agents.insert(ability.agent);
            abilities += 1;
            let body = ability.agent.character_class();
            assert_eq!(Agent::from_character_class(body), Some(ability.agent));
            assert_eq!(Agent::from_character_class(class.path), None);
            assert_eq!(body.split('/').nth(3), class.path.split('/').nth(3));
        }
    }
    assert_eq!((abilities, agents.len(), categories.len()), (390, 30, 28));
    assert_eq!(
        agents
            .into_iter()
            .map(|a| a.classes().count())
            .sum::<usize>(),
        abilities
    );
    assert_eq!(Agent::Aggrobot.codename(), "Aggrobot");
    assert_eq!(
        Agent::Aggrobot.character_class(),
        "/Game/Characters/AggroBot/AggroBot_PC.AggroBot_PC_C"
    );
    assert!(
        Agent::from_character_class("/Game/Characters/Aggrobot/Aggrobot_PC.Aggrobot_PC_C")
            .is_none()
    );
}

#[test]
fn classes_do_not_infer_ability_slots_from_package_folders() {
    let old = lookup(concat!(
        "/Game/Characters/Gumshoe/S0/Ability_E/",
        "GameObject_Gumshoe_E_TripWire.GameObject_Gumshoe_E_TripWire_C"
    ))
    .unwrap();
    let new = lookup(concat!(
        "/Game/Characters/Gumshoe/S0/Ability_4/",
        "GameObject_Gumshoe_4_TripWire.GameObject_Gumshoe_4_TripWire_C"
    ))
    .unwrap();
    assert_eq!(old.ability, new.ability);
    assert_eq!(new.ability.unwrap().slot, Slot::Grenade);
    assert_eq!(new.category, Category::Trap);
    let smoke = lookup(concat!(
        "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/",
        "Ability_Sarge_4_MapTargetSmoke_Production.Ability_Sarge_4_MapTargetSmoke_Production_C"
    ))
    .unwrap();
    assert_eq!(smoke.ability.unwrap().slot, Slot::Ability2);
    assert!(lookup("Cover2_GEN_VARIABLE.GameObject_Sequoia_X_ArenaCover_C_CAT").is_none());
    assert!(lookup(&format!("{}_ClassNetCache", old.path)).is_none());
}

#[test]
fn wushu_cyclone_boost_is_distinct_from_both_dash_classes() {
    let slots: Vec<_> = Agent::Wushu
        .classes()
        .filter(|c| c.path.contains("_CycloneBoost.") || c.path.contains("_Dash"))
        .map(|c| c.ability.unwrap().slot)
        .collect();
    assert_eq!(slots, [Slot::Ability2, Slot::Ability2, Slot::Ability1]);
}

#[test]
fn opening_a_class_and_resolving_an_ability_have_distinct_sources() {
    let path =
        "/Game/Characters/Vampire/S0/Ability_Q/Ability_Vampire_Q_Heal.Ability_Vampire_Q_Heal_C";
    let rows = ["open", "dormant", "open", "close"].map(|event| ActorRecord {
        event,
        class_path: Some(path.into()),
        actor_net_guid: 10,
        ..Default::default()
    });
    let packet = ReplayRecords {
        actors: &rows,
        ..batch(&[], &[])
    };
    let classes: Vec<_> = opens(packet).map(|(_, c)| c).collect();
    assert_eq!(classes.len(), 2);
    assert_eq!(classes[0], classes[1]);
    let mut source = health::Origin {
        character_net_guid: 12,
        ability_net_guid: 10,
        steps: vec![health::Step {
            class_path: path.into(),
            actor_net_guid: 10,
            owner_net_guid: 12,
            opened_actor_ordinal: 0,
            prior_close_actor_ordinal: None,
            owner_row_ordinal: 1,
            instigator_row_ordinal: 2,
        }],
    };
    assert_eq!(source.ability_class(), Some(classes[0]));
    source.ability_net_guid = 14;
    assert!(source.ability_class().is_none());
    source.steps.clear();
    assert!(source.ability_class().is_none());
}
