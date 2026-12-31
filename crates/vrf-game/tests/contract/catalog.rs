#![forbid(unsafe_code)]

use super::support::schema;
use std::collections::{BTreeSet, HashSet};
use vrf_decode::reflection::{Decoder, Scope};
use vrf_game::classes::{self, Agent, Asset, Category, Slot};
use vrf_records::PacketSchema;
use vrf_testkit::{
    Build,
    schema::{Group, Snapshot},
};

#[test]
fn distinct_live_and_ui_evidence() {
    let catalog = classes::CLASSES;
    assert_eq!(catalog.len(), 394);
    assert!(catalog.windows(2).all(|r| r[0].path < r[1].path));
    let mut categories = HashSet::new();
    let mut agents = BTreeSet::new();
    let mut labels = Vec::new();
    for class in catalog {
        assert_eq!(classes::lookup(class.path), Some(class));
        let leaf = class.path.rsplit_once('.').unwrap().1;
        assert!(classes::lookup(leaf).is_none());
        categories.insert(class.category);
        let Some(ability) = class.ability else {
            continue;
        };
        let row = classes::client::lookup(class.path).unwrap();
        assert_eq!(row.live, Some(class));
        assert_eq!(row.agent, ability.agent);
        agents.insert(row.agent);
        if let Some(Asset::Ability(asset, label)) = Asset::identify(class.path) {
            assert_eq!(asset, class);
            labels.push(label);
            assert_eq!(Asset::identify(&format!("/Game/Other.{leaf}")), None);
        }
    }
    assert_eq!((labels.len(), agents.len(), categories.len()), (16, 30, 28));
    assert_eq!(
        agents.iter().map(|id| id.classes().count()).sum::<usize>(),
        390
    );
    for agent in agents {
        assert_eq!(
            Agent::from_character_class(agent.character_class()),
            Some(agent)
        );
    }
    let traps = Agent::Gumshoe
        .classes()
        .filter(|c| c.path.contains("_TripWire.") && c.category == Category::Trap);
    assert_eq!(
        traps.map(|c| c.ability.unwrap().slot).collect::<Vec<_>>(),
        [Slot::Grenade, Slot::Grenade]
    );
    assert!(
        classes::client::specs()
            .iter()
            .any(|s| s.live.is_none() && s.ui_slot.is_some())
    );
}

#[test]
fn declaration_and_package_case_are_required() {
    let decoder = Decoder::for_branch(Build::V1311.branch()).unwrap();
    let scope = Scope::Main;
    let s = classes::client::specs()
        .iter()
        .find(|s| s.evidence(decoder, scope).slots.is_some())
        .unwrap();
    assert!(classes::client::registered(s.path, PacketSchema::empty(), decoder, scope).is_none());
    for good in [true, false] {
        let group = Group::new(1, s.path, s.evidence(decoder, scope).slots.unwrap())
            .field(3, "216", 4_109_980_037)
            .field(12, "215", 1_710_918_439 + u32::from(!good));
        let registry = schema(&Snapshot {
            groups: vec![group],
            ..Default::default()
        });
        assert_eq!(
            classes::client::registered(s.path, registry.packet_schema(), decoder, scope).is_some(),
            good
        );
    }
    for folder in ["DMR", "Dmr", "dmr"] {
        let path = format!("/Game/Equippables/Guns/SniperRifles/{folder}/DMR.DMR_C");
        assert_eq!(
            Asset::identify(&path).and_then(Asset::firearm),
            (folder != "dmr").then_some("Guardian")
        );
        assert!(Asset::identify(&(path + "_123")).is_none());
    }
}
