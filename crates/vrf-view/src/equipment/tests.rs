#![forbid(unsafe_code)]

use super::*;
use vrf_records::ActorRecord;

#[test]
fn live_snapshot_requires_distinct_slots_known_contents_and_exact_classes() {
    let mut classes = Classes::default();
    let open = |id, path: &'static str| ActorRecord {
        event: "open",
        actor_net_guid: id,
        time_ms: 100,
        class_path: Some(path.into()),
        ..ActorRecord::default()
    };
    classes.observe(&[
        open(
            20,
            "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C",
        ),
        open(
            22,
            "/Game/Equippables/Guns/Sidearms/Luger/LugerPistol.LugerPistol_C",
        ),
        open(24, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"),
        ActorRecord {
            event: "close",
            time_ms: 200,
            actor_net_guid: 24,
            ..ActorRecord::default()
        },
    ]);
    let mut pack = Pack::default();
    for (slot, id) in [(0, 10), (1, 12), (SHIELD, 14)] {
        pack.slots[slot] = NonZeroU32::new(id);
        pack.items.insert(id, Some(id + 10));
    }
    let snapshot = pack.snapshot(1, 100, &classes).unwrap();
    assert_eq!(snapshot.primary, Some("Vandal"));
    assert_eq!(snapshot.sidearm, Some("Ghost"));
    assert_eq!(snapshot.armor_type, Some("Heavy"));
    assert!(pack.snapshot(1, 99, &classes).is_none());
    assert!(pack.snapshot(1, 200, &classes).is_none());
    pack.items.insert(14, None);
    assert!(pack.snapshot(1, 100, &classes).is_none());
    pack.items.insert(14, Some(0));
    assert_eq!(pack.snapshot(1, 100, &classes).unwrap().armor_type, None);
    pack.slots[1] = NonZeroU32::new(14);
    assert!(pack.snapshot(1, 100, &classes).is_none());
    pack.slots[1] = NonZeroU32::new(12);
    pack.items.insert(12, Some(20));
    assert!(pack.snapshot(1, 100, &classes).is_none());
}
