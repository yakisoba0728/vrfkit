//! Public equipment names and complete observations at buy end.

use super::{
    Players, count,
    model::{Change, Loadout, Timeline},
    vitals::Vitals,
};
use crate::{
    ActorRecord, FieldRecord, PacketSchema,
    gameplay::{
        actors::Actors,
        classes::{self, Agent, Asset, Category},
    },
    groups::ARES_INVENTORY,
    wire::health::field_guid,
};
use std::collections::BTreeMap;

mod firearms;
mod lives;

const ARMOR: usize = 11;
const SLOT: &str = "/Script/ShooterGame.ItemSlot";

#[derive(Default)]
pub(super) struct Classes(Actors);

impl Classes {
    pub fn observe(&mut self, actors: &[ActorRecord]) {
        for a in actors {
            self.0.observe(a, |path| {
                Asset::identify(path).is_some() || classes::lookup(path).is_some()
            });
        }
    }

    pub(super) fn path(&self, id: u32, t: u32, packet: Option<u32>) -> Option<&str> {
        let actor = self.0.get(id)?;
        let opened = actor.opened.time <= t && packet.is_none_or(|p| p >= actor.opened.packet);
        let closed = actor
            .closed
            .is_some_and(|end| t > end.time || packet.map_or(t == end.time, |p| p >= end.packet));
        (opened && !closed).then_some(actor.class.as_ref())
    }

    fn get(&self, id: u32, t: u32) -> Option<Asset> {
        Asset::identify(self.path(id, t, None)?)
    }

    pub fn agent(&self, body: u32) -> Option<Agent> {
        Agent::from_character_class(&self.0.get(body)?.class)
    }

    pub fn weapon(&self, item: u32, t: u32) -> Option<&'static str> {
        self.get(item, t)?.weapon()
    }

    pub fn armor(&self, item: u32, t: u32, packet: Option<u32>) -> Option<&'static str> {
        let Asset::Armor(label) = Asset::identify(self.path(item, t, packet)?)? else {
            return None;
        };
        Some(label)
    }
}

#[derive(Debug, Clone, Copy)]
enum Key {
    Reset,
    Spawn,
    Binding(usize),
    Contents(u32),
    Equipped { legacy: bool },
    Firearm(firearms::Field),
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    t: u32,
    ordinal: u64,
    actor: u32,
    key: Key,
    value: Option<u32>,
}

#[derive(Default)]
pub(super) struct Gear {
    entries: Vec<Entry>,
    pub vitals: Vitals,
}

#[derive(Default)]
struct Inventory {
    bindings: [Option<u32>; ARMOR + 1],
    observed_binding: bool,
    modern: bool,
    contents: BTreeMap<u32, Option<u32>>,
    touched: Option<u32>,
}

impl Inventory {
    fn loadout(&self, p: u32, classes: &Classes, live: u32) -> Option<Loadout> {
        let (a, b, c) = (self.bindings[0]?, self.bindings[1]?, self.bindings[ARMOR]?);
        if a == b || a == c || b == c || [a, b, c].contains(&0) {
            return None;
        }
        let mut loadout = Loadout {
            p,
            primary: None,
            sidearm: None,
            armor_type: None,
        };
        for (slot, id) in [a, b, c].into_iter().enumerate() {
            let item = (*self.contents.get(&id)?)?;
            if item == 0 {
                continue;
            }
            match (slot, classes.get(item, live)?) {
                (0, Asset::Primary(name)) => loadout.primary = Some(name),
                (1, Asset::Sidearm(name)) => loadout.sidearm = Some(name),
                (2, Asset::Armor(name)) => loadout.armor_type = Some(name),
                _ => return None,
            }
        }
        Some(loadout)
    }
}

impl Gear {
    pub fn observe(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
        classes: &Classes,
    ) {
        if let Some(entry) = firearms::read(schema, row, ordinal, classes) {
            self.entries.push(entry);
            return;
        }
        if let Ok(Some(spawn)) = crate::gameplay::spawned_character_observation(row) {
            self.entries.push(Entry {
                t: row.time_ms,
                ordinal,
                actor: spawn.character.net_guid,
                key: Key::Spawn,
                value: Some(spawn.player_state_net_guid),
            });
            return;
        }
        self.vitals.pool(schema, row, ordinal);
        let (key, name, crc) = match (row.group_path.as_ref(), row.handle) {
            (ARES_INVENTORY, h @ (2 | 3 | 5 | 6 | 7 | 11 | 13)) => {
                let index = (h - 2) as usize;
                let Some(crc) = crate::gameplay::Inventory::slot_checksum(index) else {
                    return;
                };
                (Key::Binding(index), "ItemSlots", crc)
            }
            (ARES_INVENTORY, 28..=30) if row.field_name.as_deref() == Some("CurrentEquippable") => {
                (
                    Key::Equipped { legacy: true },
                    "CurrentEquippable",
                    1_729_235_497,
                )
            }
            (ARES_INVENTORY, 21..=22)
                if row.field_name.as_deref() == Some("NewCurrentEquippable") =>
            {
                (
                    Key::Equipped { legacy: false },
                    "NewCurrentEquippable",
                    3_387_035_138,
                )
            }
            (SLOT, 0) => (
                Key::Contents(row.object_net_guid.unwrap_or(0)),
                "Contents",
                914_122_246,
            ),
            _ => return,
        };
        let body = row.actor_net_guid;
        let object = row.object_net_guid.unwrap_or(0);
        let valid = body != 0
            && object != 0
            && body != object
            && (body | object) & 1 == 0
            && match key {
                Key::Contents(_) => schema.guid(object).is_none(),
                _ => schema.guid(object) == Some(("InventoryComponent", Some(body))),
            }
            && row.field_name.as_deref() == Some(name)
            && row.compatible_checksum == Some(crc)
            && schema.field(&row.group_path, row.handle) == Some((name, crc));
        let value = field_guid(row).ok().filter(|&id| {
            valid && id & 1 == 0 && id != object && id != body && row.value_i64() == Some(id.into())
        });
        self.entries.push(Entry {
            t: row.time_ms,
            ordinal,
            actor: body,
            key,
            value,
        });
    }

    pub fn finish(
        mut self,
        players: &Players,
        classes: &Classes,
        phases: &[crate::gameplay::PhaseTransition],
        out: &mut Timeline,
    ) {
        self.entries.extend(lives::resets(out, players, phases));
        self.entries
            .sort_by_key(|w| (w.t, w.ordinal, !matches!(w.key, Key::Reset)));
        let mut entries = self.entries.into_iter().peekable();
        let mut bags = Bags::default();
        for i in 0..=out.rounds.len() {
            let live = match out.rounds.get(i) {
                Some(r) => match r.live {
                    Some(t) => t,
                    None => continue,
                },
                None => u32::MAX,
            };
            while let Some(w) = entries.next_if(|w| w.t <= live) {
                bags.apply(w, players, classes, &mut self.vitals, out);
            }
            let Some(round) = out.rounds.get_mut(i) else {
                break;
            };
            let mut options = BTreeMap::new();
            for (&body, bag) in &bags.inventory {
                if bag.touched.is_none_or(|t| t < round.start) || !bag.observed_binding {
                    continue;
                }
                if let Some(p) = players.body(body) {
                    options
                        .entry(p)
                        .and_modify(|prior| *prior = None)
                        .or_insert_with(|| bag.loadout(p, classes, live));
                }
            }
            round.loadouts = options.into_values().flatten().collect();
        }
        self.vitals.finish(players, classes, out);
    }
}

#[derive(Default)]
struct Bags {
    inventory: BTreeMap<u32, Inventory>,
    active: BTreeMap<u32, u32>,
    assigned: BTreeMap<u32, u32>,
    firearms: firearms::Firearms,
}

impl Bags {
    fn forget(&mut self, body: u32, w: Entry, vitals: &mut Vitals) {
        self.firearms.forget(body);
        if let Some(bag) = self.inventory.get_mut(&body) {
            bag.touched = None;
            bag.contents.clear();
        }
        vitals.forget(w.t, w.ordinal, body, !matches!(w.key, Key::Reset));
    }

    fn apply(
        &mut self,
        w: Entry,
        players: &Players,
        classes: &Classes,
        vitals: &mut Vitals,
        out: &mut Timeline,
    ) {
        if let Key::Firearm(field) = w.key {
            self.firearms.update(w, field, players, classes, out);
            return;
        }
        let Some(p) = players.body(w.actor) else {
            return;
        };
        let body = w.actor;
        if matches!(w.key, Key::Reset) {
            self.forget(body, w, vitals);
            if self.active.get(&p) == Some(&body) {
                self.active.remove(&p);
                out.state(w.t, w.ordinal, p, Change::Weapon(None));
            }
            return;
        }
        if matches!(w.key, Key::Spawn) && w.value.and_then(|v| players.state(v)) != Some(p) {
            return;
        }
        if matches!(w.key, Key::Equipped { legacy: true })
            && self.inventory.get(&body).is_some_and(|b| b.modern)
        {
            return;
        }
        if matches!(w.key, Key::Equipped { .. } | Key::Spawn) && w.value.is_some() {
            if let Some(prior) = self.active.insert(p, body).filter(|&id| id != body) {
                self.forget(prior, w, vitals);
                out.state(w.t, w.ordinal, p, Change::Weapon(None));
            }
        }
        if matches!(w.key, Key::Spawn) {
            return;
        }
        let bag = self.inventory.entry(body).or_default();
        bag.apply(w, p, classes, vitals, out);
        if matches!(w.key, Key::Equipped { legacy: false }) {
            self.firearms.equip(w, p, classes, out);
        }
        if !matches!(w.key, Key::Binding(ARMOR))
            && !matches!(w.key, Key::Contents(slot) if Some(slot)==bag.bindings[ARMOR])
        {
            return;
        }
        let Some(item) = bag.armor().filter(|&id| id != 0) else {
            return;
        };
        let Some(old) = self.assigned.insert(item, body).filter(|&id| id != body) else {
            return;
        };
        let Some(old) = self
            .inventory
            .get_mut(&old)
            .filter(|b| b.armor() == Some(item))
        else {
            return;
        };
        if let Some(slot) = old.bindings[ARMOR] {
            old.contents.remove(&slot);
        }
    }
}

impl Inventory {
    fn held_slot(&self, w: Entry, item: u32, classes: &Classes) -> Option<u8> {
        let class = classes::lookup(classes.path(item, w.t, None)?)?;
        if class.category != Category::Ability
            || classes.get(w.actor, w.t) != Some(Asset::Body(class.ability?.agent))
        {
            return None;
        }
        let mut matches = [3_u8, 4, 5, 9].into_iter().filter(|&i| {
            self.bindings[usize::from(i)].and_then(|s| self.contents.get(&s)) == Some(&Some(item))
        });
        let slot = matches.next()?;
        matches.next().is_none().then_some(slot)
    }

    fn armor(&self) -> Option<u32> {
        *self.contents.get(&self.bindings[ARMOR]?)?
    }

    fn apply(
        &mut self,
        w: Entry,
        p: u32,
        classes: &Classes,
        vitals: &mut Vitals,
        out: &mut Timeline,
    ) {
        if w.value.is_none() {
            count(&mut out.diagnostics, "invalidInventory", 1);
        }
        match w.key {
            Key::Spawn | Key::Reset | Key::Firearm(_) => return,
            Key::Equipped { legacy } => {
                if legacy && self.modern {
                    return;
                }
                if let Some(id) = w.value {
                    self.modern |= !legacy;
                    let weapon = classes.weapon(id, w.t);
                    let change = if let Some(slot) = self.held_slot(w, id, classes) {
                        Change::HeldAbility { weapon, slot }
                    } else {
                        if id != 0 && weapon.is_none() {
                            count(&mut out.diagnostics, "unlabelledItem", 1);
                        }
                        Change::Weapon(weapon)
                    };
                    out.state(w.t, w.ordinal, p, change);
                } else {
                    out.state(w.t, w.ordinal, p, Change::Weapon(None));
                }
                return;
            }
            Key::Binding(i) => {
                self.observed_binding = true;
                let slot = w.value.filter(|&v| v != 0);
                if self.bindings[i] == slot && slot.is_some() {
                    return;
                }
                self.bindings[i] = slot;
                if i != ARMOR {
                    return;
                }
            }
            Key::Contents(id) => {
                if w.value.is_some() {
                    self.touched = Some(w.t);
                }
                self.contents.insert(id, w.value);
                if self.bindings[ARMOR] != Some(id) {
                    return;
                }
            }
        }
        vitals.slot(w.t, w.ordinal, w.actor, self.armor());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn actor(actor_net_guid: u32, path: &str) -> ActorRecord {
        ActorRecord {
            actor_net_guid,
            event: "open",
            class_path: Some(path.into()),
            ..Default::default()
        }
    }

    #[test]
    fn item_close_distinguishes_earlier_packets_at_the_same_time() {
        let mut classes = Classes::default();
        let mut shield = actor(8, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C");
        shield.packet_id = 3;
        shield.time_ms = 10;
        classes.observe(&[shield.clone()]);
        shield.event = "close";
        shield.time_ms = 20;
        shield.packet_id = 7;
        classes.observe(&[shield]);
        assert_eq!(classes.armor(8, 10, Some(2)), None);
        assert_eq!(classes.armor(8, 10, Some(3)), Some("Heavy"));
        assert_eq!(classes.armor(8, 20, Some(6)), Some("Heavy"));
        assert_eq!(classes.armor(8, 20, Some(7)), None);
        assert_eq!(classes.armor(8, 20, None), None);
        assert_eq!(classes.armor(8, 21, Some(6)), None);
    }

    #[test]
    fn a_later_class_or_legacy_equip_cannot_rewrite_weapon_history() {
        let mut classes = Classes::default();
        let mut gun = actor(
            18,
            "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C",
        );
        gun.time_ms = 10;
        classes.observe(&[gun.clone()]);
        gun.event = "close";
        gun.time_ms = 60;
        classes.observe(&[gun]);
        assert_eq!(classes.weapon(18, 9), None);
        assert_eq!(classes.weapon(18, 10), Some("Vandal"));
        assert_eq!(classes.weapon(18, 60), None);
        let mut out = Timeline::default();
        let mut bag = Inventory::default();
        for (ordinal, legacy, value) in
            [(1, true, 18), (2, false, 0), (3, true, 18), (4, false, 18)]
        {
            bag.apply(
                Entry {
                    t: 10,
                    ordinal,
                    actor: 2,
                    key: Key::Equipped { legacy },
                    value: Some(value),
                },
                1,
                &classes,
                &mut Vitals::default(),
                &mut out,
            );
        }
        assert!(out.states.iter().map(|s| s.ordinal).eq([1, 2, 4]));
        assert!(matches!(out.states[1].change, Change::Weapon(None)));
    }

    #[test]
    fn cleared_loadout_needs_fresh_contents_but_keeps_bindings() {
        let mut classes = Classes::default();
        classes.observe(&[actor(24, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C")]);
        let players = Players {
            bodies: BTreeMap::from([(2, 1), (4, 2), (6, 1)]),
            states: BTreeMap::from([(10, 1)]),
            ..Default::default()
        };
        for (key, body, value) in [
            (Key::Reset, 2, None),
            (Key::Spawn, 6, Some(10)),
            (Key::Contents(20), 4, Some(24)),
        ] {
            let mut out = Timeline::default();
            let mut bags = Bags::default();
            let mut vitals = Vitals::default();
            let apply = |bags: &mut Bags,
                         out: &mut Timeline,
                         vitals: &mut Vitals,
                         ordinal,
                         body,
                         key,
                         value| {
                bags.apply(
                    Entry {
                        t: 5,
                        ordinal,
                        actor: body,
                        key,
                        value,
                    },
                    &players,
                    &classes,
                    vitals,
                    out,
                );
            };
            for (i, (actor, key, value)) in [
                (2, Key::Equipped { legacy: false }, 0),
                (2, Key::Binding(0), 12),
                (2, Key::Binding(1), 14),
                (2, Key::Binding(ARMOR), 16),
                (2, Key::Contents(12), 0),
                (2, Key::Contents(14), 0),
                (2, Key::Contents(16), 24),
                (4, Key::Binding(ARMOR), 20),
            ]
            .into_iter()
            .enumerate()
            {
                apply(
                    &mut bags,
                    &mut out,
                    &mut vitals,
                    i as u64,
                    actor,
                    key,
                    Some(value),
                );
            }
            assert!(bags.inventory[&2].loadout(1, &classes, 5).is_some());
            apply(&mut bags, &mut out, &mut vitals, 8, body, key, value);
            assert!(bags.inventory[&2].loadout(1, &classes, 5).is_none());
            assert_eq!(bags.inventory[&2].bindings[ARMOR], Some(16));
            for (i, slot) in [12, 14, 16].into_iter().enumerate() {
                apply(
                    &mut bags,
                    &mut out,
                    &mut vitals,
                    9 + i as u64,
                    2,
                    Key::Contents(slot),
                    Some(0),
                );
            }
            let empty = bags.inventory[&2].loadout(1, &classes, 5).unwrap();
            assert!(empty.armor_type.is_none());
            vitals.finish(&players, &classes, &mut out);
            assert!(
                out.states
                    .iter()
                    .any(|s| s.p == 1 && s.ordinal == 8 && matches!(s.change, Change::Armor(None)))
            );
        }
    }

    #[test]
    fn armor_changes_clear_the_old_label_and_life_until_the_new_item_is_known() {
        let mut classes = Classes::default();
        classes.observe(&[
            actor(24, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"),
            actor(26, "/Game/Gear/LightArmorItem.LightArmorItem_C"),
        ]);
        for (key, value) in [
            (Key::Binding(ARMOR), Some(0)),
            (Key::Binding(ARMOR), Some(18)),
            (Key::Contents(16), Some(0)),
            (Key::Binding(ARMOR), None),
            (Key::Contents(16), None),
        ] {
            let mut bag = Inventory::default();
            let mut out = Timeline::default();
            let mut vitals = Vitals::default();
            let mut apply = |ordinal, key, value, out: &mut Timeline| {
                bag.apply(
                    Entry {
                        t: 7,
                        ordinal,
                        actor: 2,
                        key,
                        value,
                    },
                    1,
                    &classes,
                    &mut vitals,
                    out,
                );
            };
            apply(1, Key::Binding(ARMOR), Some(16), &mut out);
            apply(2, Key::Contents(16), Some(24), &mut out);
            out.state(7, 3, 1, Change::Armor(Some(50.)));
            apply(4, key, value, &mut out);
            apply(5, Key::Contents(18), Some(26), &mut out);
            let players = Players {
                bodies: BTreeMap::from([(2, 1)]),
                ..Default::default()
            };
            vitals.finish(&players, &classes, &mut out);
            out.states.sort_by_key(|s| s.ordinal);
            assert!(matches!(out.states[3].change, Change::ArmorType(None)));
            let expected = (matches!(key, Key::Contents(_)) && value == Some(0)).then_some(0.);
            assert!(matches!(out.states[4].change, Change::Armor(v) if v == expected));
            assert_eq!(
                out.diagnostics.contains_key("invalidInventory"),
                value.is_none()
            );
            if value == Some(18) {
                assert!(matches!(
                    out.states[5].change,
                    Change::ArmorType(Some("Light"))
                ));
                assert!(matches!(out.states[6].change, Change::Armor(None)));
            } else {
                assert_eq!(out.states.len(), 5);
            }
        }
    }
}
