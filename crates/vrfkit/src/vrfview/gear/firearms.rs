//! Ammunition belongs to the item. Only a matching hand and owner expose it.

use super::{
    ActorRecord, Asset, BTreeMap, Change, Classes, Entry, FieldRecord, Gear, Key, PacketSchema,
    Players, Timeline, count, field_guid,
};
use crate::wire::health::field_int;

const AMMO: &str = "/Script/ShooterGame.AmmoComponent";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";

#[derive(Debug, Clone, Copy)]
pub(super) enum Field {
    Owner,
    Magazine,
    Reserve,
    State(bool),
    Close,
}

fn firearm(classes: &Classes, actor: u32) -> Option<&str> {
    let path = &classes.0.get(actor)?.class;
    Asset::identify(path)?.firearm()?;
    Some(path)
}

pub(super) fn read(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    ordinal: u64,
    classes: &Classes,
) -> Option<Entry> {
    let name = row.field_name.as_deref()?;
    if !matches!(name, "Owner" | "AuthResourceAmount" | "CurrentState") {
        return None;
    }
    let actor = row.actor_net_guid;
    let class = firearm(classes, actor)?;
    let mut valid = classes.0.class_at(row) == Some(class);
    let reference = || {
        field_guid(row).ok().filter(|&id| {
            id & 1 == 0
                && id != actor
                && Some(id) != row.object_net_guid
                && row.value_i64() == Some(id.into())
        })
    };
    let (field, path, handle, crc, value) = if name == "Owner" {
        valid &= row.object_net_guid.is_none();
        (Field::Owner, class, 11, 1_022_089_157, reference())
    } else {
        let object = row.object_net_guid?;
        let (component, outer) = schema.guid(object)?;
        valid &= object != 0 && object != actor && object & 1 == 0 && outer == Some(actor);
        match (name, component) {
            ("AuthResourceAmount", "MagazineAmmo" | "ReserveAmmo") => {
                let field = if component == "MagazineAmmo" {
                    Field::Magazine
                } else {
                    Field::Reserve
                };
                let n = field_int(row)
                    .ok()
                    .filter(|&v| row.value_i64() == Some(v.into()))
                    .and_then(|n| u32::try_from(n).ok());
                (field, AMMO, 2, 4_065_072_363, n)
            }
            ("CurrentState", "EquippableStateMachine") => {
                let id = reference();
                let state = id
                    .and_then(|id| schema.guid(id))
                    .filter(|&(s, o)| !s.is_empty() && o == Some(actor));
                valid &= id == Some(0) || state.is_some();
                let reload = matches!(state, Some(("ReloadState" | "ReloadStateEmpty", _)));
                (Field::State(reload), MACHINE, 2, 4_056_670_932, id)
            }
            _ => return None,
        }
    };
    valid &= row.group_path.as_ref() == path
        && row.handle == handle
        && row.compatible_checksum == Some(crc)
        && schema.field(path, handle) == Some((name, crc));
    Some(Entry {
        t: row.time_ms,
        ordinal,
        actor,
        key: Key::Firearm(field),
        value: value.filter(|_| valid),
    })
}

impl Gear {
    pub(in crate::vrfview) fn close_items(
        &mut self,
        actors: &[ActorRecord],
        ordinal: u64,
        classes: &Classes,
    ) {
        for row in actors {
            let actor = row.actor_net_guid;
            if row.event == "close" && firearm(classes, actor).is_some() {
                self.entries.push(Entry {
                    t: row.time_ms,
                    ordinal,
                    actor,
                    key: Key::Firearm(Field::Close),
                    value: None,
                });
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Item {
    owner: Option<u32>,
    magazine: Option<u32>,
    reserve: Option<u32>,
    reloading: Option<bool>,
    seen_reload: bool,
}

impl Item {
    fn publish(self, previous: Self, w: Entry, p: u32, out: &mut Timeline) {
        if previous.magazine != self.magazine {
            out.state(w.t, w.ordinal, p, Change::MagazineAmmo(self.magazine));
        }
        if previous.reserve != self.reserve {
            out.state(w.t, w.ordinal, p, Change::ReserveAmmo(self.reserve));
        }
        if previous.reloading != self.reloading {
            out.state(w.t, w.ordinal, p, Change::Reloading(self.reloading));
        }
    }
}

#[derive(Default)]
pub(super) struct Firearms {
    held: BTreeMap<u32, u32>,
    items: BTreeMap<u32, Item>,
}

impl Firearms {
    pub(super) fn forget(&mut self, body: u32) {
        self.held.remove(&body);
    }

    pub(super) fn equip(&mut self, w: Entry, p: u32, classes: &Classes, out: &mut Timeline) {
        self.forget(w.actor);
        if !matches!(classes.get(w.actor, w.t), Some(Asset::Body(_))) {
            return;
        }
        let Some(gun) = w
            .value
            .filter(|&id| classes.get(id, w.t).and_then(Asset::firearm).is_some())
        else {
            return;
        };
        self.held.insert(w.actor, gun);
        if let Some(item) = self.items.get(&gun).filter(|i| i.owner == Some(w.actor)) {
            item.publish(Item::default(), w, p, out);
        }
    }

    pub(super) fn update(
        &mut self,
        w: Entry,
        field: Field,
        players: &Players,
        classes: &Classes,
        out: &mut Timeline,
    ) {
        let gun = w.actor;
        if firearm(classes, gun).is_none() {
            return;
        }
        let item = self.items.entry(gun).or_default();
        let prior = *item;
        if w.value.is_none() && !matches!(field, Field::Close) {
            count(&mut out.diagnostics, "invalidFirearm", 1);
        }
        match field {
            Field::Owner => item.owner = w.value.filter(|&id| players.body(id).is_some()),
            Field::Magazine => item.magazine = w.value,
            Field::Reserve => item.reserve = w.value,
            Field::State(reload) => {
                item.seen_reload |= reload && w.value.is_some();
                if !item.seen_reload {
                    return;
                }
                item.reloading = w.value.filter(|&id| id != 0).map(|_| reload);
            }
            Field::Close => {
                self.items.remove(&gun);
                self.held.retain(|&body, held| {
                    if *held != gun {
                        return true;
                    }
                    if let Some(p) = players.body(body) {
                        out.state(w.t, w.ordinal, p, Change::Weapon(None));
                    }
                    false
                });
                return;
            }
        }
        let holder = |owner: Option<u32>| {
            owner
                .filter(|b| self.held.get(b) == Some(&gun))
                .and_then(|id| players.body(id))
        };
        let (before, after) = (holder(prior.owner), holder(item.owner));
        if before != after {
            if let Some(p) = before {
                Item::default().publish(prior, w, p, out);
            }
        }
        if let Some(p) = after {
            item.publish(
                if before == after {
                    prior
                } else {
                    Item::default()
                },
                w,
                p,
                out,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Agent, tests::actor};
    use super::*;
    use crate::{
        FieldValue,
        gameplay::tests::{declaration, group},
    };
    use serde_json::{json, to_value};
    use vrf_schema::{NetGuidCache, NetworkGuid};

    const GUN: &str = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C";

    fn classes() -> Classes {
        let mut classes = Classes::default();
        for (a, c) in [
            (2, Agent::Rift.character_class()),
            (4, Agent::Clay.character_class()),
            (8, GUN),
        ] {
            classes.observe(&[ActorRecord {
                channel_index: a,
                ..actor(a, c)
            }]);
        }
        classes
    }

    #[test]
    fn amounts_and_states_require_active_channel_and_exact_component_evidence() {
        let classes = classes();
        let mut cache = NetGuidCache::new();
        group(&mut cache, 1, GUN, &[(11, "Owner", 1_022_089_157)]);
        group(
            &mut cache,
            2,
            AMMO,
            &[(2, "AuthResourceAmount", 4_065_072_363)],
        );
        group(
            &mut cache,
            3,
            MACHINE,
            &[(2, "CurrentState", 4_056_670_932)],
        );
        for (object, name, outer) in [
            (10, "MagazineAmmo", 8),
            (12, "ReserveAmmo", 8),
            (14, "EquippableStateMachine", 8),
            (16, "ReloadState", 8),
            (18, "ReloadStateEmpty", 8),
            (20, "FiringState", 8),
            (22, "ReloadState", 4),
            (24, "MagazineAmmo", 4),
            (26, "Other", 8),
        ] {
            cache
                .set_net_guid_path(object, name, Some(NetworkGuid(outer)))
                .unwrap();
        }
        let schema = PacketSchema(&cache);
        for (path, obj, v, valid) in [
            (GUN, None, 2, true),
            (GUN, None, 0, true),
            (GUN, None, 8, false),
            (GUN, Some(10), 2, false),
            (AMMO, Some(10), 0, true),
            (AMMO, Some(12), 24, true),
            (AMMO, Some(24), 4, false),
            (AMMO, Some(10), u32::MAX, false),
            (MACHINE, Some(14), 16, true),
            (MACHINE, Some(14), 18, true),
            (MACHINE, Some(14), 20, true),
            (MACHINE, Some(14), 0, true),
            (MACHINE, Some(14), 22, false),
            (MACHINE, Some(14), 28, false),
        ] {
            let handle = if path == GUN { 11 } else { 2 };
            let (name, crc) = schema.field(path, handle).unwrap();
            let mut row = FieldRecord {
                object_net_guid: obj,
                group_path: path.into(),
                handle,
                field_name: Some(name.into()),
                compatible_checksum: Some(crc),
                ..declaration(1, 8, v)
            };
            if path == AMMO {
                row.raw_bits = Some(v.to_le_bytes().to_vec().into());
                row.bit_count = 32;
                row.value = FieldValue::I64(i64::from(v as i32));
            }
            let read = |row: &FieldRecord| read(schema, row, 1, &classes).unwrap();
            let entry = read(&row);
            assert_eq!(entry.value, valid.then_some(v));
            if path == MACHINE && valid {
                assert!(matches!(entry.key, Key::Firearm(Field::State(reloading))
                        if reloading == matches!(v, 16 | 18)));
            }
            for bad in [
                FieldRecord {
                    compatible_checksum: Some(crc + 1),
                    ..row.clone()
                },
                FieldRecord {
                    channel_index: 2,
                    ..row.clone()
                },
                FieldRecord {
                    bit_count: 1,
                    ..row.clone()
                },
                FieldRecord {
                    value: FieldValue::None,
                    ..row.clone()
                },
                FieldRecord {
                    handle: handle + 1,
                    ..row
                },
            ] {
                assert_eq!(read(&bad).value, None);
            }
        }
    }

    #[test]
    fn loaded_item_changes_hands_and_resets_need_a_new_equip() {
        let players = Players {
            bodies: BTreeMap::from([(2, 1), (4, 2)]),
            ..Default::default()
        };
        let classes = classes();
        let mut out = Timeline::default();
        let mut gear = Gear::default();
        use Field::*;
        use Key::{Equipped, Firearm, Reset};
        let equip = Equipped { legacy: false };
        for (i, (actor, key, value)) in [
            (8, Firearm(Magazine), Some(0)),
            (8, Firearm(Reserve), Some(12)),
            (8, Firearm(State(false)), Some(20)),
            (2, equip, Some(8)),
            (8, Firearm(Owner), Some(2)),
            (8, Firearm(State(true)), Some(16)),
            (2, equip, Some(0)),
            (8, Firearm(State(false)), Some(20)),
            (8, Firearm(Magazine), Some(12)),
            (2, equip, Some(8)),
            (4, equip, Some(8)),
            (8, Firearm(Owner), Some(4)),
            (8, Firearm(Reserve), None),
            (8, Firearm(State(false)), Some(0)),
            (4, Reset, None),
            (8, Firearm(Magazine), Some(11)),
            (4, equip, Some(8)),
        ]
        .into_iter()
        .enumerate()
        {
            gear.entries.push(Entry {
                t: i as u32,
                actor,
                key,
                value,
                ordinal: i as u64,
            });
        }
        gear.close_items(
            &[ActorRecord {
                event: "close",
                time_ms: 17,
                ..actor(8, GUN)
            }],
            17,
            &classes,
        );
        gear.finish(&players, &classes, &[], &mut out);
        assert_eq!(out.diagnostics["invalidFirearm"], 1);
        let observed = out
            .states
            .iter()
            .map(|s| (s.t, s.p, s.change))
            .collect::<Vec<_>>();
        assert_eq!(
            to_value(observed).unwrap(),
            json!([
                [3,1,{"weapon":"Classic"}],
                [4,1,{"magazineAmmo":0}],[4,1,{"reserveAmmo":12}],[5,1,{"reloading":true}],
                [6,1,{"weapon":null}],
                [9,1,{"weapon":"Classic"}],[9,1,{"magazineAmmo":12}],[9,1,{"reserveAmmo":12}],[9,1,{"reloading":false}],
                [10,2,{"weapon":"Classic"}],
                [11,1,{"magazineAmmo":null}],[11,1,{"reserveAmmo":null}],[11,1,{"reloading":null}],
                [11,2,{"magazineAmmo":12}],[11,2,{"reserveAmmo":12}],[11,2,{"reloading":false}],
                [12,2,{"reserveAmmo":null}],[13,2,{"reloading":null}],
                [14,2,{"weapon":null}],[16,2,{"weapon":"Classic"}],[16,2,{"magazineAmmo":11}],
                [17,1,{"weapon":null}],[17,2,{"weapon":null}]
            ])
        );
    }
}
