#![forbid(unsafe_code)]

//! Replay inventory edits in clock and field order. Each buy-end snapshot
//! requires three independent bindings with fresh, unambiguous contents.

mod continuity;
mod firearms;

use crate::{
    actors::{Classes, Players},
    model::{Change, Loadout, Timeline},
    vitals::Vitals,
};
use firearms::{Firearms, Property};
use std::{collections::BTreeMap, num::NonZeroU32};
use vrf_decode::wire::health::field_guid;
use vrf_engine::ReplayRecords;
use vrf_game::{
    PhaseTransition,
    classes::{self, Asset, Category},
    spawned_character_observation,
};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const SLOT: &str = "/Script/ShooterGame.ItemSlot";
const SHIELD: usize = 11;

#[derive(Clone, Copy, Debug)]
enum Edit {
    Reset,
    Spawn,
    Bind(u8),
    Contents(u32),
    Equip { modern: bool },
    Gun(Property),
}

#[derive(Clone, Copy, Debug)]
struct Write {
    t: u32,
    order: u64,
    actor: u32,
    edit: Edit,
    value: Option<u32>,
}

impl Write {
    fn at(row: &FieldRecord, order: u64, edit: Edit, value: Option<u32>) -> Self {
        Self {
            t: row.time_ms,
            order,
            actor: row.actor_net_guid,
            edit,
            value,
        }
    }
}

fn reference(row: &FieldRecord) -> Option<u32> {
    let v = field_guid(row).ok()?;
    (v & 1 == 0
        && v != row.actor_net_guid
        && Some(v) != row.object_net_guid
        && row.value_i64() == Some(i64::from(v)))
    .then_some(v)
}

fn inventory_field(schema: PacketSchema<'_>, row: &FieldRecord, order: u64) -> Option<Write> {
    let object = row.object_net_guid.unwrap_or_default();
    let h = row.handle;
    let (edit, name, crc) = match (row.group_path.as_ref(), h) {
        (SLOT, 0) => (Edit::Contents(object), "Contents", 914_122_246),
        (INVENTORY, 28..=30) if row.field_name.as_deref() == Some("CurrentEquippable") => (
            Edit::Equip { modern: false },
            "CurrentEquippable",
            1_729_235_497,
        ),
        (INVENTORY, 21..=22) if row.field_name.as_deref() == Some("NewCurrentEquippable") => (
            Edit::Equip { modern: true },
            "NewCurrentEquippable",
            3_387_035_138,
        ),
        (INVENTORY, _) => {
            let checksum = match h {
                2 => 3_092_365_079,
                3 => 15_587_442,
                5 => 2_867_073_273,
                6 => 926_099_520,
                7 => 2_408_533_797,
                11 => 3_311_005_853,
                13 => 1_867_528_214,
                _ => return None,
            };
            (Edit::Bind((h - 2) as u8), "ItemSlots", checksum)
        }
        _ => return None,
    };
    let body = row.actor_net_guid;
    let valid = body != 0
        && object != 0
        && body != object
        && (object | body) & 1 == 0
        && row.field_name.as_deref() == Some(name)
        && row.compatible_checksum == Some(crc)
        && schema.field(&row.group_path, h) == Some((name, crc))
        && match edit {
            Edit::Contents(_) => schema.guid(object).is_none(),
            _ => schema.guid(object) == Some(("InventoryComponent", Some(body))),
        };
    Some(Write::at(
        row,
        order,
        edit,
        valid.then(|| reference(row)).flatten(),
    ))
}

#[derive(Default)]
pub(crate) struct Equipment {
    log: Vec<Write>,
    vitals: Vitals,
}

impl Equipment {
    pub fn field(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        order: u64,
        classes: &Classes,
    ) {
        if let Some(write) = firearms::field(schema, row, order, classes) {
            self.log.push(write);
        } else if let Ok(Some(spawn)) = spawned_character_observation(row) {
            self.log.push(Write {
                t: row.time_ms,
                order,
                actor: spawn.character.net_guid,
                edit: Edit::Spawn,
                value: Some(spawn.player_state_net_guid),
            });
        } else {
            self.vitals.pool(schema, row, order);
            if let Some(write) = inventory_field(schema, row, order) {
                self.log.push(write);
            }
        }
    }

    pub fn end_packet(
        &mut self,
        packet: ReplayRecords<'_>,
        base: u64,
        end: u64,
        classes: &Classes,
    ) {
        for actor in packet.actors {
            if actor.event == "close" && classes.firearm(actor.actor_net_guid).is_some() {
                self.log.push(Write {
                    t: actor.time_ms,
                    order: end,
                    actor: actor.actor_net_guid,
                    edit: Edit::Gun(Property::Close),
                    value: None,
                });
            }
        }
        self.vitals.observe(packet, base);
    }

    pub fn finish(
        mut self,
        players: &Players,
        classes: &Classes,
        phases: &[PhaseTransition],
        out: &mut Timeline,
    ) {
        continuity::append(&mut self.log, players, phases, out);
        self.log
            .sort_by_key(|w| (w.t, w.order, !matches!(w.edit, Edit::Reset)));
        let mut stock = Stock::default();
        let mut log = self.log.into_iter().peekable();
        for i in 0..out.rounds.len() {
            let Some(live) = out.rounds[i].live else {
                continue;
            };
            while let Some(write) = log.next_if(|w| w.t <= live) {
                stock.apply(write, players, classes, &mut self.vitals, out);
            }
            let round = &mut out.rounds[i];
            let mut candidates = BTreeMap::new();
            for (&body, pack) in &stock.packs {
                if !pack.had_binding || pack.touched.is_none_or(|t| t < round.start) {
                    continue;
                }
                if let Some(id) = players.body(body) {
                    candidates
                        .entry(id)
                        .and_modify(|v| *v = None)
                        .or_insert_with(|| pack.snapshot(id, live, classes));
                }
            }
            round.loadouts = candidates.into_values().flatten().collect();
        }
        for write in log {
            stock.apply(write, players, classes, &mut self.vitals, out);
        }
        self.vitals.finish(players, classes, out);
    }
}

#[derive(Default)]
struct Pack {
    // A zero binding means no slot, while a zero item in a known slot
    // denotes confirmed empty contents. Only bindings can use the niche.
    slots: [Option<NonZeroU32>; SHIELD + 1],
    had_binding: bool,
    modern: bool,
    touched: Option<u32>,
    items: FxHashMap<u32, Option<u32>>,
}

impl Pack {
    fn slot(&self, index: usize) -> Option<u32> {
        self.slots[index].map(NonZeroU32::get)
    }

    fn item(&self, slot: usize) -> Option<u32> {
        *self.items.get(&self.slot(slot)?)?
    }

    fn snapshot(&self, p: u32, live: u32, classes: &Classes) -> Option<Loadout> {
        let (a, b, c) = (self.slot(0)?, self.slot(1)?, self.slot(SHIELD)?);
        if a == b || a == c || b == c {
            return None;
        }
        let mut loadout = Loadout {
            p,
            primary: None,
            sidearm: None,
            armor_type: None,
        };
        for slot in [0, 1, SHIELD] {
            let item = self.item(slot)?;
            if item == 0 {
                continue;
            }
            match (slot, classes.asset(item, live)?) {
                (0, Asset::Primary(label)) => loadout.primary = Some(label),
                (1, Asset::Sidearm(label)) => loadout.sidearm = Some(label),
                (SHIELD, Asset::Armor(label)) => loadout.armor_type = Some(label),
                _ => return None,
            }
        }
        Some(loadout)
    }

    fn ability(&self, w: Write, item: u32, classes: &Classes) -> Option<u8> {
        let skill = classes::lookup(classes.path(item, w.t, None)?)?;
        if skill.category != Category::Ability
            || classes.asset(w.actor, w.t)? != Asset::Body(skill.ability?.agent)
        {
            return None;
        }
        let mut candidates = [3u8, 4, 5, 9]
            .into_iter()
            .filter(|&i| self.item(i.into()) == Some(item));
        let index = candidates.next()?;
        candidates.next().is_none().then_some(index)
    }

    fn change(
        &mut self,
        w: Write,
        p: u32,
        classes: &Classes,
        vitals: &mut Vitals,
        out: &mut Timeline,
    ) {
        if w.value.is_none() {
            out.note("invalidInventory");
        }
        match w.edit {
            Edit::Bind(i) => {
                let i = usize::from(i);
                self.had_binding = true;
                let new = w.value.and_then(NonZeroU32::new);
                if new.is_some() && self.slots[i] == new {
                    return;
                }
                self.slots[i] = new;
                if i != SHIELD {
                    return;
                }
            }
            Edit::Contents(id) => {
                if w.value.is_some() {
                    self.touched = Some(w.t);
                }
                self.items.insert(id, w.value);
                if self.slot(SHIELD) != Some(id) {
                    return;
                }
            }
            Edit::Equip { modern } => {
                let mut change = Change::Weapon(None);
                if let Some(id) = w.value {
                    self.modern |= modern;
                    let weapon = classes.asset(id, w.t).and_then(Asset::weapon);
                    change = if let Some(slot) = self.ability(w, id, classes) {
                        Change::Equipped { weapon, slot }
                    } else {
                        if id != 0 && weapon.is_none() {
                            out.note("unlabelledItem");
                        }
                        Change::Weapon(weapon)
                    };
                }
                out.state(w.t, w.order, p, change);
                return;
            }
            _ => return,
        }
        vitals.slot(w.t, w.order, w.actor, self.item(SHIELD));
    }
}

#[derive(Default)]
struct Stock {
    // Pack iteration only contributes to the sorted per-player snapshot.
    // A second candidate invalidates the slot regardless of order.
    packs: FxHashMap<u32, Pack>,
    active: FxHashMap<u32, u32>,
    shields: FxHashMap<u32, u32>,
    guns: Firearms,
}

impl Stock {
    fn forget(&mut self, body: u32, at: Write, vitals: &mut Vitals) {
        self.guns.forget(body);
        if let Some(pack) = self.packs.get_mut(&body) {
            pack.items.clear();
            pack.touched = None;
        }
        vitals.forget(at.t, at.order, body, !matches!(at.edit, Edit::Reset));
    }

    fn apply(
        &mut self,
        w: Write,
        players: &Players,
        classes: &Classes,
        vitals: &mut Vitals,
        out: &mut Timeline,
    ) {
        if let Edit::Gun(prop) = w.edit {
            self.guns.update(w, prop, players, classes, out);
            return;
        }
        let body = w.actor;
        let Some(p) = players.body(body) else { return };
        match w.edit {
            Edit::Reset => {
                self.forget(body, w, vitals);
                if self.active.get(&p) == Some(&body) {
                    self.active.remove(&p);
                    out.state(w.t, w.order, p, Change::Weapon(None));
                }
                return;
            }
            Edit::Spawn if w.value.and_then(|s| players.state(s)) != Some(p) => return,
            Edit::Equip { modern: false }
                if self.packs.get(&body).is_some_and(|pack| pack.modern) =>
            {
                return;
            }
            Edit::Equip { .. } | Edit::Spawn if w.value.is_some() => {
                if let Some(old) = self.active.insert(p, body).filter(|&old| old != body) {
                    self.forget(old, w, vitals);
                    out.state(w.t, w.order, p, Change::Weapon(None));
                }
                if matches!(w.edit, Edit::Spawn) {
                    return;
                }
            }
            _ => {}
        }
        let pack = self.packs.entry(body).or_default();
        pack.change(w, p, classes, vitals, out);
        if matches!(w.edit, Edit::Equip { modern: true }) {
            self.guns.equip(w, p, classes, out);
        }
        if !matches!(w.edit, Edit::Bind(i) if usize::from(i) == SHIELD)
            && !matches!(w.edit, Edit::Contents(slot) if pack.slot(SHIELD) == Some(slot))
        {
            return;
        }
        // A shield can change hands before the former owner clears its slot.
        let Some(item) = pack.item(SHIELD).filter(|&id| id != 0) else {
            return;
        };
        if let Some(old) = self.shields.insert(item, body).filter(|&b| b != body) {
            if let Some(pack) = self
                .packs
                .get_mut(&old)
                .filter(|x| x.item(SHIELD) == Some(item))
            {
                if let Some(slot) = pack.slot(SHIELD) {
                    pack.items.remove(&slot);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
